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

use drasi_contracts::sync::RwLockExt;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
};

use async_trait::async_trait;
use drasi_contracts::{OutputReadError, QueryRecoveryHead, QueryRecoveryReader};
use tokio::sync::Mutex;

use crate::graph::{
    Component, ComponentDescriptor, ComponentId, EnvelopeReaction, InputEnvelope, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, QueryChangeCodec, QueryHistoryError,
    QueryIdentityError, QueryRecoveryIdentity, QueryRecoveryView, QueryResults, ReactionCompletion,
    SnapshotConsumer, StreamId, SystemMetadata, Transformer, WakeupSource,
};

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
    fn validate(&self, query: &crate::graph::ComponentId) -> anyhow::Result<()> {
        self.identity.validate()?;
        if self.identity.query_id() != query {
            return Err(QueryIdentityError::Mismatch.into());
        }
        Ok(())
    }

    fn from_view(view: &QueryRecoveryView) -> Self {
        Self::from_head(&view.head())
    }

    fn from_head(head: &QueryRecoveryHead) -> Self {
        Self {
            sequence: head.sequence,
            generation: head.generation,
            identity: head.identity.clone(),
        }
    }

    fn head(&self) -> QueryRecoveryHead {
        QueryRecoveryHead {
            identity: self.identity.clone(),
            sequence: self.sequence,
            generation: self.generation,
        }
    }
}

fn validate_commit(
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
    handled: Mutex<HashMap<crate::graph::ComponentId, ConsumerCheckpoint>>,
    sequences: Mutex<HashMap<StreamId, u64>>,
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
struct CheckpointRecord {
    version: u32,
    checkpoint: ConsumerCheckpoint,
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
    transaction: drasi_core::graph::Transaction,
    durability: drasi_core::graph::StorageDurability,
}

const PROGRESS_SOURCE: &str = "drasi.consumer-progress";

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

    fn reference(key: &str) -> drasi_core::models::ElementReference {
        drasi_core::models::ElementReference::new(PROGRESS_SOURCE, key)
    }

    async fn get(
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

    async fn put(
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

    fn decode(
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
    async fn commit(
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
pub struct QueryResultsResource(pub Arc<dyn QueryRecoveryReader>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumerRecoveryPolicy {
    Strict,
    AutoReset,
    AutoSkipGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsumerRecoveryAction {
    ReplaceSnapshot,
    Skip,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerRecoveryDecision {
    version: u32,
    pub action: ConsumerRecoveryAction,
    #[serde(deserialize_with = "required_previous")]
    pub previous: Option<ConsumerCheckpoint>,
}

fn required_previous<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ConsumerCheckpoint>, D::Error> {
    <Option<ConsumerCheckpoint> as serde::Deserialize>::deserialize(deserializer)
}

impl ConsumerRecoveryDecision {
    const ANNOTATION: &'static str = "drasi.consumer-recovery-decision.v1";

    pub fn from_envelope(envelope: &crate::graph::ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        let Some(entry) = envelope
            .annotations()
            .entries()
            .find(|entry| entry.key() == Self::ANNOTATION)
        else {
            return Ok(None);
        };
        let crate::graph::ContextValue::Bytes(bytes) = entry.value() else {
            return Err(
                ConsumerRecoveryError::InvalidDecision("annotation is not bytes".into()).into(),
            );
        };
        let decision: Self = serde_json::from_slice(&bytes)
            .map_err(|error| ConsumerRecoveryError::InvalidDecision(error.to_string()))?;
        if decision.version != 1 {
            return Err(ConsumerRecoveryError::InvalidDecision(format!(
                "unsupported decision version {}",
                decision.version
            ))
            .into());
        }
        Ok(Some(decision))
    }

    fn annotate(
        &self,
        envelope: &mut crate::graph::ChangeEnvelope,
        component: &ComponentId,
    ) -> anyhow::Result<()> {
        envelope.append_annotation(crate::graph::ContextEntry::try_new(
            component.clone(),
            Self::ANNOTATION,
            crate::graph::ContextValue::Bytes(Arc::from(serde_json::to_vec(self)?)),
        )?)?;
        Ok(())
    }
}

fn read_cursor(
    cursor: &RwLock<Option<ConsumerCheckpoint>>,
) -> anyhow::Result<Option<ConsumerCheckpoint>> {
    Ok(cursor.read_checked("consumer replay cursor")?.clone())
}

struct ReplayWakeup {
    results: Arc<dyn QueryRecoveryReader>,
    pending: Arc<AtomicBool>,
    cursor: Arc<RwLock<Option<ConsumerCheckpoint>>>,
}
#[async_trait]
impl WakeupSource for ReplayWakeup {
    async fn wait(&self) -> anyhow::Result<()> {
        loop {
            let after = if self.pending.load(Ordering::Acquire) {
                None
            } else {
                read_cursor(&self.cursor)?.map(|cursor| cursor.head())
            };
            self.results.wait_recovery(after.as_ref()).await?;
            if self.pending.load(Ordering::Acquire) || self.has_pending().await? {
                return Ok(());
            }
        }
    }
    async fn has_pending(&self) -> anyhow::Result<bool> {
        if self.pending.load(Ordering::Acquire) {
            return Ok(true);
        }
        let head = match self.results.recovery_head().await {
            Ok(view) => view,
            Err(OutputReadError::NotReady(_)) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        Ok(read_cursor(&self.cursor)?.as_ref() != Some(&ConsumerCheckpoint::from_head(&head)))
    }
}

/// A query-row transformer that joins an initial snapshot/retained suffix to the
/// already bound live pipe. Consumer checkpoints are written only by actual reactions.
pub struct QueryReplayTransformer {
    descriptor: ComponentDescriptor,
    query_id: crate::ComponentId,
    results: Arc<dyn QueryRecoveryReader>,
    progress: Arc<dyn DeliveryProgressStore>,
    policy: ConsumerRecoveryPolicy,
    stream: StreamId,
    pending: Arc<AtomicBool>,
    cursor: Arc<RwLock<Option<ConsumerCheckpoint>>>,
}

impl QueryReplayTransformer {
    pub fn new(
        id: ComponentId,
        query_id: crate::ComponentId,
        stream: StreamId,
        results: QueryResults,
        progress: Arc<dyn DeliveryProgressStore>,
        policy: ConsumerRecoveryPolicy,
    ) -> Self {
        Self::with_reader(id, query_id, stream, Arc::new(results), progress, policy)
    }

    // INVARIANT: port; replay descriptor
    #[allow(clippy::expect_used)]
    pub fn with_reader(
        id: ComponentId,
        query_id: crate::ComponentId,
        stream: StreamId,
        results: Arc<dyn QueryRecoveryReader>,
        progress: Arc<dyn DeliveryProgressStore>,
        policy: ConsumerRecoveryPolicy,
    ) -> Self {
        let descriptor = ComponentDescriptor::try_new(
            id,
            vec![
                PortDescriptor::new(
                    PortId::try_new("in").expect("port"),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                ),
                PortDescriptor::new(
                    PortId::try_new("out").expect("port"),
                    PortDirection::Output,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                ),
            ],
        )
        .expect("replay descriptor");
        Self {
            descriptor,
            query_id,
            results,
            progress,
            policy,
            stream,
            pending: Arc::new(AtomicBool::new(true)),
            cursor: Arc::new(RwLock::new(None)),
        }
    }

    async fn forward(
        &self,
        envelope: &crate::graph::ChangeEnvelope,
    ) -> anyhow::Result<OutputEnvelope> {
        let sequence = self.progress.allocate_sequence(&self.stream).await?;
        Ok(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: envelope.derive(
                crate::graph::emission_id(&self.stream, sequence)?,
                envelope.changes().clone(),
                SystemMetadata::new(self.stream.clone(), sequence)
                    .with_ordering(envelope.system().ordering())
                    .with_timestamp(
                        envelope
                            .system()
                            .timestamp()
                            .unwrap_or_else(chrono::Utc::now),
                    ),
            ),
        })
    }

    fn validate_envelope(
        &self,
        envelope: &crate::graph::ChangeEnvelope,
        head: &QueryRecoveryHead,
    ) -> anyhow::Result<u64> {
        let identity = QueryRecoveryIdentity::from_envelope(envelope)?;
        if identity != head.identity
            || identity.query_id() != &self.query_id
            || QueryChangeCodec::metadata(envelope)?.query_id != self.query_id
        {
            return Err(QueryIdentityError::Mismatch.into());
        }
        let generation = QueryChangeCodec::query_generation(envelope)?;
        if generation != head.generation {
            return Err(ConsumerRecoveryError::GenerationMismatch {
                expected: head.generation,
                actual: generation,
            }
            .into());
        }
        if QueryChangeCodec::is_snapshot(envelope)
            || QueryChangeCodec::is_progress_only(envelope)
            || ConsumerRecoveryDecision::from_envelope(envelope)?.is_some()
        {
            return Err(ConsumerRecoveryError::InvalidInput(
                "consumer recovery control is not a live producer event".into(),
            )
            .into());
        }
        let sequence = QueryChangeCodec::query_sequence(envelope)?;
        if sequence == 0 || sequence > head.sequence {
            return Err(ConsumerRecoveryError::InvalidInput(
                "sequence lies outside committed producer output".into(),
            )
            .into());
        }
        Ok(sequence)
    }

    async fn decision(
        &self,
        view: &QueryRecoveryView,
        previous: Option<ConsumerCheckpoint>,
        action: ConsumerRecoveryAction,
        target_sequence: u64,
    ) -> anyhow::Result<OutputEnvelope> {
        let sequence = self.progress.allocate_sequence(&self.stream).await?;
        let system =
            SystemMetadata::new(self.stream.clone(), sequence).with_timestamp(chrono::Utc::now());
        let mut envelope = match action {
            ConsumerRecoveryAction::ReplaceSnapshot => QueryChangeCodec::snapshot_envelope(
                &view.snapshot.projector,
                &self.query_id,
                &view.snapshot,
                self.descriptor.id(),
                system,
            )?,
            ConsumerRecoveryAction::Skip => {
                log::warn!(
                    "Consumer {} explicitly skips to query {} generation {} sequence {}",
                    self.descriptor.id(),
                    self.query_id,
                    view.snapshot.generation,
                    target_sequence
                );
                QueryChangeCodec::progress_envelope(
                    &view.snapshot.projector,
                    &self.query_id,
                    target_sequence,
                    view.snapshot.generation,
                    self.descriptor.id(),
                    system,
                )?
            }
        };
        view.identity
            .annotate(&mut envelope, self.descriptor.id())?;
        ConsumerRecoveryDecision {
            version: 1,
            action,
            previous,
        }
        .annotate(&mut envelope, self.descriptor.id())?;
        Ok(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope,
        })
    }

    async fn recover(
        &mut self,
        input: Option<&crate::graph::ChangeEnvelope>,
    ) -> anyhow::Result<Vec<OutputEnvelope>> {
        let ready = self.results.wait_recovery(None).await?;
        let initial = self.pending.load(Ordering::Acquire);
        let previous = if initial {
            self.progress.load(&self.query_id).await?
        } else {
            read_cursor(&self.cursor)?
        };
        if let Some(previous) = &previous {
            previous.validate(&self.query_id)?;
        }
        let input_sequence = input.map(QueryChangeCodec::query_sequence).transpose()?;
        if !initial {
            if let (Some(previous), Some(input)) = (&previous, input) {
                if previous.identity == ready.identity
                    && previous.generation == ready.generation
                    && previous.sequence <= ready.sequence
                {
                    let sequence = self.validate_envelope(input, &ready)?;
                    if sequence <= previous.sequence {
                        return Ok(Vec::new());
                    }
                    if previous.sequence.checked_add(1) == Some(sequence) {
                        let output = self.forward(input).await?;
                        let mut next = previous.clone();
                        next.sequence = sequence;
                        self.publish_cursor(&ready, next).await?;
                        return Ok(vec![output]);
                    }
                }
            }
        }
        let replay_after = previous.as_ref().and_then(|previous| {
            (initial
                || input_sequence.is_none()
                || input_sequence.is_some_and(|sequence| {
                    sequence > previous.sequence
                        && previous.sequence.checked_add(1) != Some(sequence)
                }))
            .then_some(previous.sequence)
        });
        let view = self.results.recovery_view(replay_after).await?;
        let head = view.head();
        if view.identity.query_id() != &self.query_id {
            return Err(QueryIdentityError::Mismatch.into());
        }
        if let Some(input) = input {
            self.validate_envelope(input, &head)?;
        }
        let target = ConsumerCheckpoint::from_view(&view);
        let mut next = target.clone();
        let mut output = Vec::new();
        match &previous {
            None => {
                output.push(
                    self.decision(
                        &view,
                        None,
                        ConsumerRecoveryAction::ReplaceSnapshot,
                        target.sequence,
                    )
                    .await?,
                );
            }
            Some(previous)
                if previous.identity != target.identity
                    || previous.generation != target.generation =>
            {
                if previous.identity == target.identity {
                    if previous.generation > target.generation {
                        return Err(ConsumerRecoveryError::GenerationMismatch {
                            expected: previous.generation,
                            actual: target.generation,
                        }
                        .into());
                    }
                    if previous.sequence > target.sequence {
                        return Err(ConsumerRecoveryError::CheckpointAhead {
                            sequence: previous.sequence,
                            latest: target.sequence,
                        }
                        .into());
                    }
                }
                let action = match self.policy {
                    ConsumerRecoveryPolicy::Strict => {
                        return Err(if previous.identity != target.identity {
                            QueryIdentityError::Mismatch.into()
                        } else {
                            ConsumerRecoveryError::ResetRequired.into()
                        });
                    }
                    ConsumerRecoveryPolicy::AutoReset => ConsumerRecoveryAction::ReplaceSnapshot,
                    ConsumerRecoveryPolicy::AutoSkipGap => ConsumerRecoveryAction::Skip,
                };
                output.push(
                    self.decision(&view, Some(previous.clone()), action, target.sequence)
                        .await?,
                );
            }
            Some(previous) => {
                if previous.sequence > target.sequence {
                    return Err(ConsumerRecoveryError::CheckpointAhead {
                        sequence: previous.sequence,
                        latest: target.sequence,
                    }
                    .into());
                }
                if !initial && input_sequence.is_some_and(|sequence| sequence <= previous.sequence)
                {
                    return Ok(Vec::new());
                }
                if target.sequence > previous.sequence {
                    if let Some(history) = &view.retained {
                        let mut last = None;
                        for envelope in history {
                            let sequence = self.validate_envelope(envelope, &head)?;
                            if last.is_some_and(|last: u64| last.checked_add(1) != Some(sequence)) {
                                return Err(ConsumerRecoveryError::InvalidInput(
                                    "retained suffix has an interior gap".into(),
                                )
                                .into());
                            }
                            last = Some(sequence);
                        }
                        if last.is_some_and(|last| last != target.sequence) {
                            return Err(ConsumerRecoveryError::InvalidInput(
                                "retained suffix does not end at committed query head".into(),
                            )
                            .into());
                        }
                        let first = history
                            .first()
                            .map(QueryChangeCodec::query_sequence)
                            .transpose()?;
                        let gap = previous.sequence.checked_add(1) != first;
                        if gap {
                            match self.policy {
                                ConsumerRecoveryPolicy::Strict => {
                                    return Err(QueryHistoryError::Unavailable {
                                        requested: previous.sequence,
                                        oldest: view.oldest_sequence.unwrap_or(target.sequence),
                                        latest: target.sequence,
                                    }
                                    .into());
                                }
                                ConsumerRecoveryPolicy::AutoReset => {
                                    output.push(
                                        self.decision(
                                            &view,
                                            Some(previous.clone()),
                                            ConsumerRecoveryAction::ReplaceSnapshot,
                                            target.sequence,
                                        )
                                        .await?,
                                    );
                                }
                                ConsumerRecoveryPolicy::AutoSkipGap => {
                                    let skipped_to = first
                                        .map(|first| {
                                            first
                                                .checked_sub(1)
                                                .ok_or(ConsumerRecoveryError::SequenceExhausted)
                                        })
                                        .transpose()?
                                        .unwrap_or(target.sequence);
                                    output.push(
                                        self.decision(
                                            &view,
                                            Some(previous.clone()),
                                            ConsumerRecoveryAction::Skip,
                                            skipped_to,
                                        )
                                        .await?,
                                    );
                                }
                            }
                        }
                        if !gap || self.policy == ConsumerRecoveryPolicy::AutoSkipGap {
                            for envelope in history {
                                output.push(self.forward(envelope).await?);
                            }
                        }
                    } else if let Some(input) = input {
                        let sequence = self.validate_envelope(input, &head)?;
                        if previous.sequence.checked_add(1) != Some(sequence) {
                            return Err(ConsumerRecoveryError::Gap {
                                handled: previous.sequence,
                                received: sequence,
                            }
                            .into());
                        }
                        output.push(self.forward(input).await?);
                        next.sequence = sequence;
                    }
                }
            }
        }
        self.publish_cursor(&head, next).await?;
        Ok(output)
    }

    async fn publish_cursor(
        &self,
        head: &QueryRecoveryHead,
        next: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        let current = self.results.recovery_head().await?;
        if current.identity != head.identity || current.generation != head.generation {
            return Err(QueryIdentityError::Mismatch.into());
        }
        *self.cursor.write_checked("consumer replay cursor")? = Some(next);
        self.pending.store(false, Ordering::Release);
        Ok(())
    }
}

#[async_trait]
impl Component for QueryReplayTransformer {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &crate::graph::StartContext) -> anyhow::Result<()> {
        *self.cursor.write_checked("consumer replay cursor")? = None;
        self.pending.store(true, Ordering::Release);
        Ok(())
    }
    crate::passive_component_lifecycle!(initialize, pause, resume, stop, dispose);
}

#[async_trait]
impl Transformer for QueryReplayTransformer {
    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        Some(Arc::new(ReplayWakeup {
            results: self.results.clone(),
            pending: self.pending.clone(),
            cursor: self.cursor.clone(),
        }))
    }
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.recover(None).await
    }
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.recover(Some(&input.envelope)).await
    }
}

/// Native handling checkpoint adapter. Acceptance-only reactions are rejected.
pub struct CheckpointedReaction {
    inner: Box<dyn EnvelopeReaction>,
    progress: Arc<dyn DeliveryProgressStore>,
    accept_skipped_resets: bool,
    checkpoint_failure: ConsumerRecoveryPolicy,
    /// The latest handled checkpoint whose write failed under `AutoSkipGap`.
    uncommitted: Option<ConsumerCheckpoint>,
}

impl CheckpointedReaction {
    pub fn new(
        inner: Box<dyn EnvelopeReaction>,
        progress: Arc<dyn DeliveryProgressStore>,
    ) -> anyhow::Result<Self> {
        if inner.completion() != ReactionCompletion::Handled {
            anyhow::bail!("handled checkpoints cannot wrap an acceptance-only reaction");
        }
        anyhow::ensure!(
            inner.recovery_contract().delivery.is_none(),
            "checkpointed reaction cannot forward retirement proof that excludes its progress store"
        );
        Ok(Self {
            inner,
            progress,
            accept_skipped_resets: false,
            checkpoint_failure: ConsumerRecoveryPolicy::Strict,
            uncommitted: None,
        })
    }

    /// What a failed checkpoint write after successful handling does.
    /// `Strict` and `AutoReset` report the failure, so the delivery is
    /// retried (and the effect may repeat). `AutoSkipGap` keeps delivering:
    /// the handled input is acknowledged, later checkpoints advance past it,
    /// and after a restart before the next successful write the inputs since
    /// the last stored checkpoint are delivered again.
    pub fn checkpoint_failure_policy(mut self, policy: ConsumerRecoveryPolicy) -> Self {
        self.checkpoint_failure = policy;
        self
    }

    /// Accept explicit progress-only AutoSkipGap decisions, including their
    /// expected prior cursor. This never permits arbitrary live discontinuities.
    pub fn allow_skipped_resets(mut self) -> Self {
        self.accept_skipped_resets = true;
        self
    }
}

#[async_trait]
impl Component for CheckpointedReaction {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.inner.descriptor()
    }
    fn recovery_contract(&self) -> crate::graph::ComponentRecovery {
        self.inner.recovery_contract()
    }
    fn query_api(&self) -> Option<Arc<crate::graph::QueryApi>> {
        self.inner.query_api()
    }
    fn source_schema_reader(&self) -> Option<Arc<dyn crate::graph::SourceSchemaReader>> {
        self.inner.source_schema_reader()
    }
    fn output_readers(&self) -> crate::graph::OutputReaders {
        self.inner.output_readers()
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({
            "inner": self.inner.configuration()?,
            "accept_skipped_resets": self.accept_skipped_resets,
            "continue_after_checkpoint_failure":
                self.checkpoint_failure == ConsumerRecoveryPolicy::AutoSkipGap,
        }))
    }
    fn binds_inputs(&self) -> bool {
        self.inner.binds_inputs()
    }
    async fn bind_inputs(&mut self, bindings: &[crate::graph::InputBinding]) -> anyhow::Result<()> {
        self.inner.bind_inputs(bindings).await
    }
    fn bind_control(&mut self, control: crate::graph::ComponentControl) {
        self.inner.bind_control(control);
    }
    fn bind_bootstrap(&mut self, ports: crate::graph::BootstrapPorts) {
        self.inner.bind_bootstrap(ports);
    }
    fn control_handler(&self) -> Option<Arc<dyn crate::graph::ControlHandler>> {
        self.inner.control_handler()
    }
    fn requires_readiness_confirmation(&self) -> bool {
        self.inner.requires_readiness_confirmation()
    }
    async fn initialize(
        &mut self,
        context: &crate::graph::InitializeContext,
    ) -> anyhow::Result<()> {
        self.inner.initialize(context).await
    }
    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()> {
        self.inner.start(context).await
    }
    async fn pause(&mut self, context: &crate::graph::PauseContext) -> anyhow::Result<()> {
        self.inner.pause(context).await
    }
    async fn resume(&mut self, context: &crate::graph::ResumeContext) -> anyhow::Result<()> {
        self.inner.resume(context).await
    }
    async fn stop(&mut self, context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.inner.stop(context).await
    }
    /// Erasure removes the progress store's scoped records first, so a retried
    /// disposal repeats an idempotent deletion before the inner reaction's.
    async fn dispose(&mut self, context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            self.progress.erase().await?;
        }
        self.inner.dispose(context).await
    }
    fn management(&self) -> Option<&dyn crate::graph::ComponentManagement> {
        self.inner.management()?;
        Some(self)
    }
    fn management_mut(&mut self) -> Option<&mut dyn crate::graph::ComponentManagement> {
        self.inner.management_mut()?;
        Some(self)
    }
}

#[async_trait]
impl crate::graph::ComponentManagement for CheckpointedReaction {
    fn assess(
        &self,
        current: &crate::graph::ComponentSpecification,
        proposed: &crate::graph::ComponentSpecification,
    ) -> anyhow::Result<Option<crate::graph::Assessment>> {
        self.inner
            .management()
            .ok_or_else(|| anyhow::anyhow!("inner reaction no longer exposes management"))?
            .assess(current, proposed)
    }
    async fn apply(
        &mut self,
        context: &crate::graph::ApplyContext,
        update: crate::graph::ComponentUpdateContext,
    ) -> Result<(), crate::graph::ApplyError> {
        self.inner
            .management_mut()
            .ok_or_else(|| crate::graph::ApplyError::Refused {
                now_requires: Some(crate::graph::UpdateBoundary::Replace),
                reason: "inner reaction no longer exposes management".into(),
            })?
            .apply(context, update)
            .await?;
        if self.inner.recovery_contract().delivery.is_some() {
            return Err(crate::graph::ApplyError::Damaged(anyhow::anyhow!(
                "checkpointed reaction cannot forward retirement proof that excludes its progress store"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl EnvelopeReaction for CheckpointedReaction {
    fn batching(&self) -> anyhow::Result<Option<crate::graph::ReactionBatching>> {
        self.inner.batching()
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        let limits = self
            .batching()?
            .ok_or_else(|| anyhow::anyhow!("inner reaction does not support batching"))?;
        limits.validate_inputs(&inputs)?;
        for input in inputs {
            self.handle(input).await?;
        }
        Ok(())
    }
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    /// Exposed only where the inner reaction supports snapshots on `port`; the
    /// wrapper itself runs the checkpointed replacement workflow.
    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        if self.inner.snapshot_consumer(port).is_some() {
            Some(self)
        } else {
            None
        }
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let query = QueryChangeCodec::metadata(&input.envelope)?.query_id;
        let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
        let generation = QueryChangeCodec::query_generation(&input.envelope)?;
        let checkpoint = ConsumerCheckpoint {
            sequence,
            generation,
            identity: QueryRecoveryIdentity::from_envelope(&input.envelope)?,
        };
        checkpoint.validate(&query)?;
        let decision = ConsumerRecoveryDecision::from_envelope(&input.envelope)?;
        let snapshot = QueryChangeCodec::is_snapshot(&input.envelope);
        let progress_only = QueryChangeCodec::is_progress_only(&input.envelope);
        match &decision {
            Some(decision) => {
                if let Some(previous) = &decision.previous {
                    previous.validate(&query)?;
                }
                match decision.action {
                    ConsumerRecoveryAction::ReplaceSnapshot if snapshot && !progress_only => {}
                    ConsumerRecoveryAction::Skip
                        if progress_only
                            && !snapshot
                            && input.envelope.changes().operations().is_empty() =>
                    {
                        if !self.accept_skipped_resets {
                            return Err(ConsumerRecoveryError::SkipNotAllowed.into());
                        }
                    }
                    _ => {
                        return Err(ConsumerRecoveryError::InvalidDecision(
                            "decision does not match the envelope's control kind".into(),
                        )
                        .into());
                    }
                }
            }
            None if snapshot || progress_only => {
                return Err(ConsumerRecoveryError::ResetRequired.into());
            }
            None if sequence == 0 => {
                return Err(ConsumerRecoveryError::InvalidInput(
                    "live query sequences begin at one".into(),
                )
                .into());
            }
            None => {}
        }
        let stored = self.progress.load(&query).await?;
        if let Some(stored) = &stored {
            stored.validate(&query)?;
        }
        // A newer handled checkpoint whose write failed under AutoSkipGap
        // stands in for the stored one until a later write succeeds.
        let handled = match (&stored, &self.uncommitted) {
            (Some(stored), Some(uncommitted))
                if uncommitted.identity == stored.identity
                    && uncommitted.generation == stored.generation
                    && uncommitted.sequence > stored.sequence =>
            {
                Some(uncommitted.clone())
            }
            (None, Some(uncommitted)) => Some(uncommitted.clone()),
            _ => stored.clone(),
        };
        if let Some(handled) = &handled {
            if handled.identity == checkpoint.identity
                && handled.generation == generation
                && handled.sequence >= sequence
            {
                return Ok(());
            }
        }
        if let Some(decision) = decision {
            if stored != decision.previous {
                return Err(ConsumerRecoveryError::CheckpointConflict.into());
            }
            let handled = stored;
            validate_commit(handled.as_ref(), &checkpoint, true)?;
            if decision.action == ConsumerRecoveryAction::ReplaceSnapshot {
                let port = input.port.clone();
                let Some(consumer) = self.inner.snapshot_consumer(&port) else {
                    anyhow::bail!(
                        "reaction input {port} does not support explicit snapshot replacement"
                    );
                };
                consumer.replace_snapshot(input).await?;
            }
            self.progress
                .commit_recovery(&query, handled, checkpoint)
                .await?;
            self.uncommitted = None;
            Ok(())
        } else {
            validate_commit(handled.as_ref(), &checkpoint, false)?;
            let previous = handled.as_ref().map_or(0, |handled| handled.sequence);
            if previous
                .checked_add(1)
                .ok_or(ConsumerRecoveryError::SequenceExhausted)?
                != sequence
            {
                return Err(ConsumerRecoveryError::Gap {
                    handled: previous,
                    received: sequence,
                }
                .into());
            }
            self.inner.handle(input).await?;
            match self
                .progress
                .commit_handled(&query, checkpoint.clone())
                .await
            {
                Ok(()) => {
                    self.uncommitted = None;
                    Ok(())
                }
                Err(error) if self.checkpoint_failure == ConsumerRecoveryPolicy::AutoSkipGap => {
                    log::warn!(
                        "Consumer checkpoint {} of query {query} was not stored; continuing \
                         under AutoSkipGap (redelivered after a restart): {error:#}",
                        checkpoint.sequence
                    );
                    self.uncommitted = Some(checkpoint);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }
}

#[async_trait]
impl SnapshotConsumer for CheckpointedReaction {
    /// Runs the full checkpointed workflow (decision, conflict and checkpoint
    /// validation, the inner replacement, then recovery commit); a live or
    /// progress-only envelope is never accepted as a snapshot.
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            QueryChangeCodec::is_snapshot(&input.envelope)
                && !QueryChangeCodec::is_progress_only(&input.envelope),
            "snapshot replacement requires a snapshot envelope"
        );
        EnvelopeReaction::handle(self, input).await
    }
}

pub struct QueryReplayFactory {
    descriptor: crate::graph::FactoryDescriptor,
}

impl Default for QueryReplayFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: crate::graph::FactoryDescriptor {
                implementation: crate::graph::ImplementationIdentity::try_new(
                    "drasi.lib/query-replay",
                    "1",
                )
                .expect("implementation"),
                role: crate::graph::ComponentRole::Transformer,
                configuration_version: 1,
                configuration: crate::graph::ConfigurationSchema {
                    fields: [("query_id", true), ("stream", true), ("recovery", false)]
                        .into_iter()
                        .map(|(name, required)| {
                            (
                                Arc::from(name),
                                crate::graph::ConfigurationField {
                                    constraint: None,
                                    value_type: crate::graph::ConfigurationType::String,
                                    required,
                                    secret: false,
                                },
                            )
                        })
                        .collect(),
                    allow_additional: false,
                },
                dependencies: std::collections::BTreeMap::from([
                    (
                        Arc::from("results"),
                        crate::graph::ResourceRequirement::exactly_one::<QueryResultsResource>(
                            crate::graph::ResourceRole::LiveResults,
                        ),
                    ),
                    (
                        Arc::from("progress"),
                        crate::graph::ResourceRequirement::exactly_one::<DeliveryProgressResource>(
                            crate::graph::ResourceRole::StateStore,
                        ),
                    ),
                ]),
            },
        }
    }
}

#[async_trait]
impl crate::graph::ComponentFactory for QueryReplayFactory {
    fn describe(
        &self,
        _context: &crate::graph::ConstructionContext,
    ) -> anyhow::Result<crate::graph::ComponentDescription> {
        Ok(crate::graph::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &crate::graph::FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, spec: &crate::graph::ComponentSpecification) -> anyhow::Result<()> {
        for port in spec.descriptor.ports() {
            crate::graph::validate_schema(QueryChangeCodec::schema().descriptor(), port.schema())?;
        }
        if spec.descriptor.ports().len() != 2
            || !spec
                .descriptor
                .ports()
                .iter()
                .any(|port| port.id().as_str() == "in" && port.direction() == PortDirection::Input)
            || !spec.descriptor.ports().iter().any(|port| {
                port.id().as_str() == "out" && port.direction() == PortDirection::Output
            })
        {
            anyhow::bail!("query replay requires one input and one output");
        }
        if let Some(crate::graph::ConfigurationValue::Literal(value)) =
            spec.configuration.get("stream")
        {
            StreamId::try_new(
                value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid replay stream"))?,
            )?;
        }
        if let Some(crate::graph::ConfigurationValue::Literal(value)) =
            spec.configuration.get("recovery")
        {
            if !matches!(value.as_str(), Some("strict" | "autoReset" | "autoSkipGap")) {
                anyhow::bail!("unknown consumer recovery policy");
            }
        }
        Ok(())
    }
    async fn create(
        &self,
        context: crate::graph::ConstructionContext,
    ) -> Result<crate::graph::ConstructedComponent, crate::graph::ComponentCreationError> {
        let results = context
            .resources::<QueryResultsResource>("results")
            .map_err(crate::graph::ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                crate::graph::ComponentCreationError::terminal(anyhow::anyhow!(
                    "missing query results"
                ))
            })?;
        let progress = context
            .resources::<DeliveryProgressResource>("progress")
            .map_err(crate::graph::ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                crate::graph::ComponentCreationError::terminal(anyhow::anyhow!(
                    "missing consumer progress"
                ))
            })?;
        let config = context.configuration();
        let query = config
            .get("query_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                crate::graph::ComponentCreationError::terminal(anyhow::anyhow!("missing query id"))
            })?;
        let stream = config
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                crate::graph::ComponentCreationError::terminal(anyhow::anyhow!("missing stream"))
            })?;
        let policy = match config
            .get("recovery")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("strict")
        {
            "strict" => ConsumerRecoveryPolicy::Strict,
            "autoReset" => ConsumerRecoveryPolicy::AutoReset,
            "autoSkipGap" => ConsumerRecoveryPolicy::AutoSkipGap,
            _ => {
                return Err(crate::graph::ComponentCreationError::terminal(
                    anyhow::anyhow!("unknown consumer recovery policy"),
                ))
            }
        };
        let instance = QueryReplayTransformer::with_reader(
            context.component_id.clone(),
            crate::graph::ComponentId::try_new(query)
                .map_err(crate::graph::ComponentCreationError::terminal)?,
            StreamId::try_new(stream).map_err(crate::graph::ComponentCreationError::terminal)?,
            results.0.clone(),
            progress.0.clone(),
            policy,
        );
        Ok(crate::graph::ConstructedComponent::transformer(Box::new(
            instance,
        )))
    }
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    use crate::test_helpers::lifecycle_contexts;

    struct Reaction {
        descriptor: ComponentDescriptor,
        bound: bool,
        control: Option<crate::graph::ComponentControl>,
    }

    #[async_trait]
    impl Component for Reaction {
        fn description(&self) -> crate::graph::ComponentDescription {
            crate::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn binds_inputs(&self) -> bool {
            true
        }
        async fn bind_inputs(&mut self, _: &[crate::graph::InputBinding]) -> anyhow::Result<()> {
            self.bound = true;
            Ok(())
        }
        fn requires_readiness_confirmation(&self) -> bool {
            true
        }
        fn bind_control(&mut self, control: crate::graph::ComponentControl) {
            self.control = Some(control);
        }
        fn configuration(&self) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({"kind": "capable"}))
        }
        async fn start(&mut self, _context: &crate::graph::StartContext) -> anyhow::Result<()> {
            anyhow::ensure!(self.bound, "input binding was lost");
            self.control
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("control binding was lost"))?
                .ready()?;
            Ok(())
        }
        crate::passive_component_lifecycle!(initialize, pause, resume, stop);
        async fn dispose(&mut self, _context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl EnvelopeReaction for Reaction {
        fn completion(&self) -> ReactionCompletion {
            ReactionCompletion::Handled
        }
        fn batching(&self) -> anyhow::Result<Option<crate::graph::ReactionBatching>> {
            Ok(Some(crate::graph::ReactionBatching {
                max_inputs: 2,
                max_operations: 8,
                max_bytes: 4096,
                max_delay_ms: 10,
            }))
        }
        async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn wrapper_preserves_input_control_readiness_configuration_and_batch_policy() {
        let id = crate::test_helpers::component_id(726);
        let plane = crate::graph::ControlPlane::new(4).unwrap();
        let generation = crate::graph::ComponentGeneration(1);
        let (control, _receiver) = plane.attach(id.clone(), generation).unwrap();
        let inner = Reaction {
            descriptor: ComponentDescriptor::try_new(
                id.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("in").unwrap(),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .unwrap(),
            bound: false,
            control: None,
        };
        let progress = Arc::new(MemoryDeliveryProgress::default());
        let stream = StreamId::try_new("replay/out").unwrap();
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
        let mut wrapped = CheckpointedReaction::new(Box::new(inner), progress.clone()).unwrap();
        assert!(wrapped.binds_inputs());
        assert!(wrapped.requires_readiness_confirmation());
        assert_eq!(wrapped.batching().unwrap().unwrap().max_inputs, 2);
        assert_eq!(wrapped.configuration().unwrap()["inner"]["kind"], "capable");
        wrapped.bind_inputs(&[]).await.unwrap();
        wrapped.bind_control(control);
        wrapped.start(&lifecycle_contexts::start()).await.unwrap();
        assert!(plane.is_ready(&id, generation));
        assert!(wrapped.handle_batch(Vec::new()).await.is_err());
        wrapped.stop(&lifecycle_contexts::stop()).await.unwrap();
        for _ in 0..2 {
            wrapped.dispose(&lifecycle_contexts::erase()).await.unwrap();
        }
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
    }
}
