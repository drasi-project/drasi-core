// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Delivery progress stores: the checkpoint a consumer commits with its delivered input.

use super::*;

#[async_trait]
pub trait DeliveryProgressStore: Send + Sync {
    fn durability(&self) -> drasi_core::graph::StorageDurability {
        drasi_core::graph::StorageDurability::UNKNOWN
    }

    async fn load(
        &self,
        query: &crate::graph::ComponentId,
    ) -> anyhow::Result<Option<ConsumerCheckpoint>>;
    async fn commit_handled(
        &self,
        query: &crate::graph::ComponentId,
        checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()>;
    /// Commit an explicitly handled replacement or accepted skip, conditional on
    /// the cursor that authorized it. Ordinary commits must not change identity.
    async fn commit_recovery(
        &self,
        _query: &crate::graph::ComponentId,
        _previous: Option<ConsumerCheckpoint>,
        _checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        Err(ConsumerRecoveryError::RecoveryCommitUnsupported.into())
    }
    async fn allocate_sequence(&self, stream: &StreamId) -> anyhow::Result<u64>;
    /// Permanently remove this store's consumer progress and producer
    /// sequences. Idempotent; stores without scoped deletion refuse it.
    async fn erase(&self) -> anyhow::Result<()> {
        Err(ConsumerRecoveryError::EraseUnsupported.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerCheckpoint {
    pub sequence: u64,
    pub generation: u64,
    /// Never infer this from a query ID or a matching sequence/generation.
    pub identity: QueryRecoveryIdentity,
}

#[derive(Debug, thiserror::Error)]
pub enum ConsumerRecoveryError {
    #[error(transparent)]
    Identity(#[from] QueryIdentityError),
    #[error("consumer checkpoint regression")]
    CheckpointRegression,
    #[error("consumer checkpoint changed before the recovery decision committed")]
    CheckpointConflict,
    #[error("consumer checkpoint {sequence} is ahead of query head {latest}")]
    CheckpointAhead { sequence: u64, latest: u64 },
    #[error("query generation differs: expected {expected}, received {actual}")]
    GenerationMismatch { expected: u64, actual: u64 },
    #[error("unexplained consumer sequence gap: handled {handled}, received {received}")]
    Gap { handled: u64, received: u64 },
    #[error("query reset requires an explicitly authorized replacement or skip")]
    ResetRequired,
    #[error("consumer has not enabled explicit skipped-reset decisions")]
    SkipNotAllowed,
    #[error("consumer progress store does not support conditional recovery commits")]
    RecoveryCommitUnsupported,
    #[error("invalid consumer checkpoint: {0}")]
    InvalidCheckpoint(String),
    #[error("invalid consumer recovery decision: {0}")]
    InvalidDecision(String),
    #[error("invalid live query input: {0}")]
    InvalidInput(String),
    #[error("consumer sequence exhausted")]
    SequenceExhausted,
    #[error("consumer progress store does not support scoped deletion")]
    EraseUnsupported,
}

impl ConsumerCheckpoint {
    pub(super) fn validate(&self, query: &crate::graph::ComponentId) -> anyhow::Result<()> {
        self.identity.validate()?;
        if self.identity.query_id() != query {
            return Err(QueryIdentityError::Mismatch.into());
        }
        Ok(())
    }

    pub(super) fn from_view(view: &QueryRecoveryView) -> Self {
        Self::from_head(&view.head())
    }

    pub(super) fn from_head(head: &QueryRecoveryHead) -> Self {
        Self {
            sequence: head.sequence,
            generation: head.generation,
            identity: head.identity.clone(),
        }
    }

    pub(super) fn head(&self) -> QueryRecoveryHead {
        QueryRecoveryHead {
            identity: self.identity.clone(),
            sequence: self.sequence,
            generation: self.generation,
        }
    }
}

pub(super) fn validate_commit(
    previous: Option<&ConsumerCheckpoint>,
    next: &ConsumerCheckpoint,
    recovery: bool,
) -> anyhow::Result<()> {
    if let Some(previous) = previous {
        if previous.identity != next.identity {
            if recovery {
                return Ok(());
            }
            return Err(QueryIdentityError::Mismatch.into());
        }
        if previous.sequence > next.sequence || previous.generation > next.generation {
            return Err(ConsumerRecoveryError::CheckpointRegression.into());
        }
        if previous.generation != next.generation && !recovery {
            return Err(ConsumerRecoveryError::ResetRequired.into());
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct MemoryDeliveryProgress {
    pub(super) handled: Mutex<HashMap<crate::graph::ComponentId, ConsumerCheckpoint>>,
    pub(super) sequences: Mutex<HashMap<StreamId, u64>>,
}

#[async_trait]
impl DeliveryProgressStore for MemoryDeliveryProgress {
    fn durability(&self) -> drasi_core::graph::StorageDurability {
        drasi_core::graph::StorageDurability::VOLATILE
    }

    async fn load(
        &self,
        query: &crate::graph::ComponentId,
    ) -> anyhow::Result<Option<ConsumerCheckpoint>> {
        Ok(self.handled.lock().await.get(query).cloned())
    }
    async fn commit_handled(
        &self,
        query: &crate::graph::ComponentId,
        checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        checkpoint.validate(query)?;
        let mut handled = self.handled.lock().await;
        validate_commit(handled.get(query), &checkpoint, false)?;
        handled.insert(query.to_owned(), checkpoint);
        Ok(())
    }
    async fn commit_recovery(
        &self,
        query: &crate::graph::ComponentId,
        previous: Option<ConsumerCheckpoint>,
        checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        checkpoint.validate(query)?;
        let mut handled = self.handled.lock().await;
        if handled.get(query) != previous.as_ref() {
            return Err(ConsumerRecoveryError::CheckpointConflict.into());
        }
        validate_commit(previous.as_ref(), &checkpoint, true)?;
        handled.insert(query.to_owned(), checkpoint);
        Ok(())
    }
    async fn allocate_sequence(&self, stream: &StreamId) -> anyhow::Result<u64> {
        let mut sequences = self.sequences.lock().await;
        let previous = sequences.get(stream).copied().unwrap_or(0);
        let next = previous
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("replay producer sequence exhausted"))?;
        sequences.insert(stream.clone(), next);
        Ok(next)
    }
    async fn erase(&self) -> anyhow::Result<()> {
        self.handled.lock().await.clear();
        self.sequences.lock().await.clear();
        Ok(())
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckpointRecord {
    pub(super) version: u32,
    pub(super) checkpoint: ConsumerCheckpoint,
}

/// Consumer progress kept in a computation index provider (for example
/// `drasi.rocksdb/indexes`) in its own `consumer-progress.<graph>` scope.
///
/// Every checkpoint commit and producer-sequence allocation is one serialized,
/// cancellation-safe provider transaction: the conditional check and the write
/// commit together or not at all. Durability is the provider's declaration.
/// An interrupted or uncertain commit fences this view; reopen it to continue.
/// [`DeliveryProgressStore::erase`] removes only this consumer's progress.
pub struct IndexDeliveryProgress {
    pub(super) transaction: drasi_core::graph::Transaction,
    pub(super) durability: drasi_core::graph::StorageDurability,
}

pub(super) const PROGRESS_SOURCE: &str = "drasi.consumer-progress";

impl IndexDeliveryProgress {
    pub async fn open(
        provider: &dyn drasi_core::graph::IndexProvider,
        graph: &str,
        consumer: &crate::graph::ComponentId,
    ) -> anyhow::Result<Self> {
        crate::graph::validate_identifier("graph", graph)?;
        let indexes = provider
            .create_indexes(&format!("consumer-progress.{graph}"), consumer)
            .await?;
        Ok(Self {
            durability: indexes.durability(),
            transaction: drasi_core::graph::Transaction::for_processing(indexes),
        })
    }

    /// Join provider I/O before reopening the same storage.
    pub async fn shutdown(&self) -> anyhow::Result<()> {
        Ok(self.transaction.shutdown().await?)
    }

    pub(super) fn reference(key: &str) -> drasi_core::models::ElementReference {
        drasi_core::models::ElementReference::new(PROGRESS_SOURCE, key)
    }

    pub(super) async fn get(
        index: &dyn drasi_core::interface::ElementIndex,
        key: &str,
    ) -> drasi_core::graph::Result<Option<String>> {
        let Some(element) = index.get_element(&Self::reference(key)).await? else {
            return Ok(None);
        };
        match element.as_ref() {
            drasi_core::models::Element::Node { properties, .. } => {
                match properties.get("record") {
                    Some(drasi_core::models::ElementValue::String(record)) => {
                        Ok(Some(record.to_string()))
                    }
                    _ => Err(drasi_core::interface::IndexError::CorruptedData.into()),
                }
            }
            _ => Err(drasi_core::interface::IndexError::CorruptedData.into()),
        }
    }

    pub(super) async fn put(
        index: &dyn drasi_core::interface::ElementIndex,
        key: &str,
        record: String,
    ) -> drasi_core::graph::Result<()> {
        let mut properties = drasi_core::models::ElementPropertyMap::new();
        properties.insert(
            "record",
            drasi_core::models::ElementValue::String(record.into()),
        );
        index
            .set_element(
                &drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: Self::reference(key),
                        labels: Arc::from([]),
                        effective_from: 0,
                    },
                    properties,
                },
                &Vec::new(),
            )
            .await?;
        Ok(())
    }

    pub(super) fn decode(
        query: &crate::graph::ComponentId,
        record: &str,
    ) -> anyhow::Result<ConsumerCheckpoint> {
        let record: CheckpointRecord = serde_json::from_str(record)
            .map_err(|error| ConsumerRecoveryError::InvalidCheckpoint(error.to_string()))?;
        if record.version != 2 {
            return Err(ConsumerRecoveryError::InvalidCheckpoint(format!(
                "unsupported record version {}",
                record.version
            ))
            .into());
        }
        record.checkpoint.validate(query)?;
        Ok(record.checkpoint)
    }

    /// Runs `check` and, when it accepts, writes `checkpoint` in one transaction.
    pub(super) async fn commit(
        &self,
        query: &crate::graph::ComponentId,
        checkpoint: ConsumerCheckpoint,
        check: impl FnOnce(Option<ConsumerCheckpoint>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        checkpoint.validate(query)?;
        let key = format!("handled:{query}");
        let record = serde_json::to_string(&CheckpointRecord {
            version: 2,
            checkpoint,
        })?;
        let index = self.transaction.resources().indexes().element_index.clone();
        self.transaction
            .run(async {
                let previous = match Self::get(index.as_ref(), &key).await? {
                    Some(previous) => match Self::decode(query, &previous) {
                        Ok(previous) => Some(previous),
                        Err(error) => return Ok(Err(error)),
                    },
                    None => None,
                };
                if let Err(error) = check(previous) {
                    return Ok(Err(error));
                }
                Self::put(index.as_ref(), &key, record).await?;
                Ok(Ok(()))
            })
            .await?
    }
}

#[async_trait]
impl DeliveryProgressStore for IndexDeliveryProgress {
    fn durability(&self) -> drasi_core::graph::StorageDurability {
        self.durability
    }

    async fn load(
        &self,
        query: &crate::graph::ComponentId,
    ) -> anyhow::Result<Option<ConsumerCheckpoint>> {
        let key = format!("handled:{query}");
        let index = self.transaction.resources().indexes().element_index.clone();
        self.transaction
            .run(async { Self::get(index.as_ref(), &key).await })
            .await?
            .map(|record| Self::decode(query, &record))
            .transpose()
    }
    async fn commit_handled(
        &self,
        query: &crate::graph::ComponentId,
        checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        let next = checkpoint.clone();
        self.commit(query, checkpoint, |previous| {
            validate_commit(previous.as_ref(), &next, false)
        })
        .await
    }
    async fn commit_recovery(
        &self,
        query: &crate::graph::ComponentId,
        expected: Option<ConsumerCheckpoint>,
        checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        let next = checkpoint.clone();
        self.commit(query, checkpoint, |previous| {
            if previous != expected {
                return Err(ConsumerRecoveryError::CheckpointConflict.into());
            }
            validate_commit(previous.as_ref(), &next, true)
        })
        .await
    }
    async fn allocate_sequence(&self, stream: &StreamId) -> anyhow::Result<u64> {
        let key = format!("producer:{stream}");
        let index = self.transaction.resources().indexes().element_index.clone();
        self.transaction
            .run(async {
                let previous = match Self::get(index.as_ref(), &key).await? {
                    Some(record) => match record.parse::<u64>() {
                        Ok(previous) => previous,
                        Err(_) => {
                            return Ok(Err(ConsumerRecoveryError::InvalidCheckpoint(
                                "invalid producer sequence".into(),
                            )
                            .into()))
                        }
                    },
                    None => 0,
                };
                let Some(next) = previous.checked_add(1) else {
                    return Ok(Err(anyhow::anyhow!("replay sequence exhausted")));
                };
                Self::put(index.as_ref(), &key, next.to_string()).await?;
                Ok(Ok(next))
            })
            .await?
    }
    async fn erase(&self) -> anyhow::Result<()> {
        let index = self.transaction.resources().indexes().element_index.clone();
        self.transaction
            .run(async { Ok(index.clear().await?) })
            .await?;
        Ok(())
    }
}

pub struct DeliveryProgressResource(pub Arc<dyn DeliveryProgressStore>);
