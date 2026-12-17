// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Opt-in, ordered operation completion. Transactional business state shares the
//! progress commit. External effects need destination-side atomic deduplication.

mod retirement;
pub(crate) use retirement::DeliveryRetirement;
pub use retirement::{DeliveryReactionResource, DeliveryRetirementState};

use anyhow::Context as _;
use std::{collections::VecDeque, num::NonZeroUsize};

use async_trait::async_trait;
use drasi_core::{
    graph::{IndexBundle, QueryExecutionError, Transaction},
    interface::IndexError,
};
use serde::{Deserialize, Serialize};

use super::{
    EnvelopeCodec, InputEnvelope, PortId, RecoveryScope, ReplayRejection, StreamId,
    TransactionContext,
};
use drasi_contracts::output::identity::{Candidate, Producer};

const METADATA_KEY: &str = "computation:delivery:v1";
const MAX_METADATA_BYTES: usize = 4 * 1024 * 1024;

use drasi_contracts::delivery::{batch_identity, bounded_identifier, delivery_item, operation_id};
pub use drasi_contracts::{
    DeliveryBatch, DeliveryBatchIdentity, DeliveryHandler, DeliveryItem, DeliveryScope,
};
use drasi_contracts::{DeliveryFailure, DeliveryFailureClass, DeliveryId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryOptions {
    pub scope: RecoveryScope,
    pub max_streams: NonZeroUsize,
    pub receipts_per_stream: NonZeroUsize,
}

impl DeliveryOptions {
    /// Validate bounds before acquiring delivery storage or accepting a recipe.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.max_streams.get() <= 256
                && self.receipts_per_stream.get() <= 1024
                && self.max_streams.get() * self.receipts_per_stream.get() <= 4096,
            "delivery progress supports at most 256 streams, 1024 receipts per stream and 4096 total receipts"
        );
        Ok(())
    }
}

/// Business state and handled identity commit in the runner's one transaction.
/// Use only the borrowed context for mutable business state: no external effects,
/// nested transactions, independent writes, workers, or commit-sensitive mutable
/// fields on the handler. Atomicity is per operation, not the entire input batch.
/// Failures are classified with [`drasi_contracts::DeliveryFailure`]
/// and retried by the graph, never by the runner.
#[async_trait]
pub trait TransactionalDeliveryHandler: Send + Sync {
    async fn handle(
        &self,
        item: DeliveryItem<'_>,
        context: &TransactionContext<'_>,
    ) -> anyhow::Result<()>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DeliveryMode {
    #[default]
    External,
    Transactional,
}

impl DeliveryMode {
    fn is_external(&self) -> bool {
        *self == Self::External
    }
}

enum DeliveryTarget<'a> {
    External(&'a mut dyn DeliveryHandler),
    Transactional(&'a dyn TransactionalDeliveryHandler),
}

impl DeliveryTarget<'_> {
    fn mode(&self) -> DeliveryMode {
        match self {
            Self::External(_) => DeliveryMode::External,
            Self::Transactional(_) => DeliveryMode::Transactional,
        }
    }
}

enum DeliveryAttempt {
    Complete,
    Failed(anyhow::Error),
}

/// Whether a handler settled its failed operation as skipped.
fn settled_skip(error: &anyhow::Error) -> bool {
    drasi_contracts::delivery_failure_class(error) == Some(DeliveryFailureClass::Skipped)
}

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("delivery ledger is invalid: {0}")]
    InvalidLedger(String),
    #[error("delivery ledger cannot be decoded: {0}")]
    Decode(#[source] serde_json::Error),
    #[error("delivery ledger belongs to another subscriber")]
    ScopeMismatch,
    #[error("delivery handling mode differs from the runner or persisted progress")]
    ModeMismatch,
    #[error("delivery stream capacity is exhausted")]
    StreamCapacity,
    #[error("logical output {sequence} still has unfinished operations")]
    Pending { sequence: u64 },
    /// The handler failed and the runner kept only the completed operation
    /// prefix; delivering the same input again resumes at `id`.
    #[error("operation {id} did not complete: {source}")]
    Handling {
        id: DeliveryId,
        #[source]
        source: anyhow::Error,
    },
    /// The handler settled `skipped` operations as skipped
    /// ([`DeliveryFailureClass::Skipped`]); the runner advanced past them
    /// and delivered the rest of the input. Carried in a permanent
    /// [`DeliveryFailure`] so the graph applies the reaction's skip policy.
    #[error(
        "{} of the input's operations were skipped; the first: {first}",
        skipped
    )]
    Skipped {
        skipped: usize,
        #[source]
        first: anyhow::Error,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    sequence: u64,
    digest: [u8; 32],
    operations: usize,
    completed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamProgress {
    port: PortId,
    stream: StreamId,
    producer: Producer,
    handled: u64,
    receipts: VecDeque<Receipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryProgress {
    pub port: PortId,
    pub stream: StreamId,
    pub handled_sequence: u64,
    pub latest_sequence: u64,
    pub completed_operations: usize,
    pub operations: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    version: u32,
    scope: DeliveryScope,
    #[serde(default, skip_serializing_if = "DeliveryMode::is_external")]
    mode: DeliveryMode,
    streams: Vec<StreamProgress>,
}

impl Ledger {
    fn validate(
        &self,
        scope: &DeliveryScope,
        options: &DeliveryOptions,
        mode: DeliveryMode,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(self.version == 1, "unsupported delivery ledger version");
        self.scope.validate()?;
        if self.scope != *scope {
            return Err(DeliveryError::ScopeMismatch.into());
        }
        if self.mode != mode {
            return Err(DeliveryError::ModeMismatch.into());
        }
        anyhow::ensure!(
            self.streams.len() <= options.max_streams.get(),
            "too many delivery streams"
        );
        let mut streams = std::collections::BTreeSet::new();
        for stream in &self.streams {
            bounded_identifier(stream.port.as_str())?;
            bounded_identifier(stream.stream.as_str())?;
            stream.producer.validate(&stream.stream)?;
            anyhow::ensure!(
                streams.insert((&stream.port, &stream.stream))
                    && !stream.receipts.is_empty()
                    && stream.receipts.len() <= options.receipts_per_stream.get(),
                "invalid delivery stream or receipt count"
            );
            let mut previous = 0;
            for (index, receipt) in stream.receipts.iter().enumerate() {
                anyhow::ensure!(
                    receipt.sequence > previous
                        && receipt.completed <= receipt.operations
                        && (receipt.completed == receipt.operations
                            || index + 1 == stream.receipts.len()),
                    "invalid delivery receipt order or completion"
                );
                previous = receipt.sequence;
            }
            let last = stream.receipts.back().context("nonempty receipts")?;
            anyhow::ensure!(
                if last.completed == last.operations {
                    stream.handled == last.sequence
                } else {
                    stream.handled < last.sequence
                        && stream
                            .receipts
                            .iter()
                            .rev()
                            .nth(1)
                            .is_none_or(|previous| previous.sequence == stream.handled)
                },
                "delivery handled cursor disagrees with receipts"
            );
        }
        Ok(())
    }

    fn admit(
        &mut self,
        input: &InputEnvelope,
        candidate: &Candidate,
        options: &DeliveryOptions,
    ) -> anyhow::Result<(usize, usize, bool)> {
        let found = self.streams.iter().position(|stream| {
            stream.port == input.port && stream.stream == *input.envelope.system().stream()
        });
        let index = match found {
            Some(index) => index,
            None => {
                if self.streams.len() == options.max_streams.get() {
                    return Err(DeliveryError::StreamCapacity.into());
                }
                self.streams.push(StreamProgress {
                    port: input.port.clone(),
                    stream: input.envelope.system().stream().clone(),
                    producer: candidate.producer.clone(),
                    handled: 0,
                    receipts: VecDeque::new(),
                });
                self.streams.len() - 1
            }
        };
        let stream = &mut self.streams[index];
        if stream.producer != candidate.producer {
            if !candidate.producer.supersedes(&stream.producer) {
                return Err(ReplayRejection::ProducerChanged.into());
            }
            // A later output generation of the same durable query (a reset or
            // recreation) starts a fresh sequence space on the same stream;
            // the reset discarded the earlier generation's obligations.
            stream.producer = candidate.producer.clone();
            stream.handled = 0;
            stream.receipts.clear();
        }
        if let Some(receipt) = stream
            .receipts
            .iter()
            .find(|receipt| receipt.sequence == candidate.sequence)
        {
            if receipt.digest != candidate.digest
                || receipt.operations != input.envelope.changes().operations().len()
            {
                return Err(ReplayRejection::PayloadConflict(candidate.sequence).into());
            }
            return Ok((index, receipt.completed, false));
        }
        if let Some(last) = stream.receipts.back() {
            if candidate.sequence <= last.sequence {
                return Err(ReplayRejection::ReceiptExpired(candidate.sequence).into());
            }
            if last.completed != last.operations {
                return Err(DeliveryError::Pending {
                    sequence: last.sequence,
                }
                .into());
            }
        }
        if stream.receipts.len() == options.receipts_per_stream.get() {
            stream.receipts.pop_front();
        }
        stream.receipts.push_back(Receipt {
            sequence: candidate.sequence,
            digest: candidate.digest,
            operations: input.envelope.changes().operations().len(),
            completed: 0,
        });
        if input.envelope.changes().operations().is_empty() {
            stream.handled = candidate.sequence;
        }
        Ok((index, 0, true))
    }
}

/// One explicitly owned progress ledger over a dedicated atomic index bundle.
/// It never retains input payloads: an upstream lossless journal must keep input
/// until deliver succeeds. No worker, retry, hashing or storage is added to
/// ordinary reactions. Serialize calls and await shutdown before opening a replacement.
pub struct DeliveryRunner {
    transaction: Transaction,
    scope: DeliveryScope,
    codec: EnvelopeCodec,
    options: DeliveryOptions,
    mode: DeliveryMode,
    ledger: Option<Ledger>,
}

impl DeliveryRunner {
    pub fn new(
        scope: DeliveryScope,
        indexes: IndexBundle,
        codec: EnvelopeCodec,
        options: DeliveryOptions,
    ) -> anyhow::Result<Self> {
        scope.validate()?;
        options.validate()?;
        anyhow::ensure!(
            options.scope.survives(indexes.durability())
                == drasi_core::interface::FailureSurvival::Guaranteed,
            "delivery progress storage does not satisfy the requested failure scope"
        );
        anyhow::ensure!(
            indexes.cleanup().is_some(),
            "delivery progress needs an asynchronous cleanup owner"
        );
        Ok(Self {
            transaction: Transaction::try_new(indexes)?,
            scope,
            codec,
            options,
            mode: DeliveryMode::External,
            ledger: None,
        })
    }

    /// Commit context state and each operation's completion together. Persisted
    /// external progress cannot be reinterpreted as transactional-state progress.
    pub fn new_transactional(
        scope: DeliveryScope,
        indexes: IndexBundle,
        codec: EnvelopeCodec,
        options: DeliveryOptions,
    ) -> anyhow::Result<Self> {
        let mut runner = Self::new(scope, indexes, codec, options)?;
        runner.mode = DeliveryMode::Transactional;
        Ok(runner)
    }

    pub fn uses_transactional_state(&self) -> bool {
        self.mode == DeliveryMode::Transactional
    }

    /// Whether an uncertain commit or rollback fenced this runner's storage
    /// owner. A fenced runner refuses every later delivery and progress read;
    /// its owner reopens a runner from storage, which reloads the committed
    /// ledger and so resolves the uncertainty, before delivering again.
    pub fn recovery_required(&self) -> bool {
        self.transaction.recovery_required()
    }

    /// Read one committed business-state value in this transactional subscriber's
    /// namespace. Uses the runner's actual storage owner and transaction gate;
    /// no independent writer or commit capability escapes to the caller.
    ///
    /// Calls must remain serialized with delivery and shutdown. Interrupted reads
    /// follow the owner's normal cleanup/reconstruction contract.
    pub async fn read_state(
        &mut self,
        key: &str,
    ) -> anyhow::Result<Option<drasi_core::models::ElementValue>> {
        anyhow::ensure!(
            self.mode == DeliveryMode::Transactional,
            "business-state reads require transactional delivery"
        );
        self.load().await?;
        let index = self
            .transaction
            .resources()
            .indexes()
            .element_index
            .as_ref();
        let subscriber = self.scope.subscriber();
        Ok(self
            .transaction
            .run(async {
                Ok(
                    crate::graph::component::transaction::read_value(index, subscriber, key)
                        .await
                        .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?,
                )
            })
            .await?)
    }

    fn metadata_key(&self) -> drasi_core::interface::OutputPartition {
        drasi_core::interface::OutputPartition::Component(self.scope.subscriber().clone())
            .metadata(METADATA_KEY)
    }

    async fn load(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.transaction.recovery_required(),
            "delivery progress requires cleanup and reconstruction"
        );
        if self.ledger.is_some() {
            return Ok(());
        }
        let outbox = self
            .transaction
            .resources()
            .outbox_writer()
            .context("validated outbox")?;
        let (head, records) = self
            .transaction
            .run(async {
                let head = outbox.read_latest_sequence(&self.metadata_key()).await?;
                let records = if head == Some(1) {
                    outbox.read_from(&self.metadata_key(), 0).await?
                } else {
                    Vec::new()
                };
                Ok((head, records))
            })
            .await?;
        let ledger = match (head, records.as_slice()) {
            (None, []) => Ledger {
                version: 1,
                scope: self.scope.clone(),
                mode: self.mode,
                streams: Vec::new(),
            },
            (Some(1), [(1, bytes)]) if bytes.len() <= MAX_METADATA_BYTES => {
                serde_json::from_slice(bytes).map_err(DeliveryError::Decode)?
            }
            _ => {
                return Err(DeliveryError::InvalidLedger(
                    "expected one bounded metadata row at sequence one".into(),
                )
                .into())
            }
        };
        ledger.validate(&self.scope, &self.options, self.mode)?;
        self.ledger = Some(ledger);
        Ok(())
    }

    fn encode_ledger(&self, ledger: &Ledger) -> anyhow::Result<Vec<u8>> {
        ledger.validate(&self.scope, &self.options, self.mode)?;
        let bytes = serde_json::to_vec(ledger)?;
        anyhow::ensure!(
            bytes.len() <= MAX_METADATA_BYTES,
            "delivery ledger exceeds four MiB"
        );
        Ok(bytes)
    }

    async fn save(&mut self, ledger: Ledger) -> anyhow::Result<()> {
        let bytes = self.encode_ledger(&ledger)?;
        let outbox = self
            .transaction
            .resources()
            .outbox_writer()
            .context("validated outbox")?;
        self.transaction
            .run(async {
                outbox.append(&self.metadata_key(), 1, &bytes).await?;
                Ok(())
            })
            .await?;
        self.ledger = Some(ledger);
        Ok(())
    }

    pub async fn deliver(
        &mut self,
        input: &InputEnvelope,
        handler: &mut dyn DeliveryHandler,
    ) -> anyhow::Result<()> {
        self.deliver_to(input, DeliveryTarget::External(handler))
            .await
    }

    pub async fn deliver_transactional(
        &mut self,
        input: &InputEnvelope,
        handler: &dyn TransactionalDeliveryHandler,
    ) -> anyhow::Result<()> {
        self.deliver_to(input, DeliveryTarget::Transactional(handler))
            .await
    }

    async fn transactional_attempt(
        &self,
        item: DeliveryItem<'_>,
        handler: &dyn TransactionalDeliveryHandler,
        ledger: &Ledger,
    ) -> anyhow::Result<DeliveryAttempt> {
        let bytes = self.encode_ledger(ledger)?;
        let resources = self.transaction.resources();
        let context = TransactionContext::new(
            self.scope.subscriber(),
            resources.indexes().element_index.as_ref(),
            StreamId::try_new(item.position.stream())?,
            item.position.sequence(),
        );
        let outbox = resources.outbox_writer().context("validated outbox")?;
        let id = item.id.clone();
        let failed = |source| {
            IndexError::other(DeliveryError::Handling {
                id: id.clone(),
                source,
            })
        };
        let result = self
            .transaction
            .run(async {
                handler.handle(item, &context).await.map_err(failed)?;
                context.validate().map_err(failed)?;
                outbox.append(&self.metadata_key(), 1, &bytes).await?;
                Ok(())
            })
            .await;
        match result {
            Ok(()) => Ok(DeliveryAttempt::Complete),
            Err(QueryExecutionError::Index(IndexError::Other(error)))
                if !self.transaction.recovery_required() =>
            {
                match error.downcast::<DeliveryError>() {
                    Ok(error) => match *error {
                        DeliveryError::Handling { source, .. } => {
                            Ok(DeliveryAttempt::Failed(source))
                        }
                        error => Err(QueryExecutionError::Index(IndexError::other(error)).into()),
                    },
                    Err(error) => Err(QueryExecutionError::Index(IndexError::Other(error)).into()),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn deliver_to(
        &mut self,
        input: &InputEnvelope,
        mut target: DeliveryTarget<'_>,
    ) -> anyhow::Result<()> {
        if self.mode != target.mode() {
            return Err(DeliveryError::ModeMismatch.into());
        }
        bounded_identifier(input.port.as_str())?;
        bounded_identifier(input.envelope.system().stream().as_str())?;
        let candidate = Candidate::new(&input.envelope, &self.codec)?;
        self.load().await?;
        let mut ledger = self.ledger.as_ref().context("loaded ledger")?.clone();
        let (stream, completed, added) = ledger.admit(input, &candidate, &self.options)?;
        // Record identity and exact content before any destination can act.
        if added {
            self.save(ledger).await?;
        }
        let identity = batch_identity(&self.scope, input, &candidate)?;
        let mut skipped: Option<(usize, anyhow::Error)> = None;
        for (index, operation) in input
            .envelope
            .changes()
            .operations()
            .iter()
            .enumerate()
            .skip(completed)
        {
            let id = operation_id(&self.scope, input, &candidate, operation.ordinal())?;
            let mut next = self.ledger.as_ref().context("loaded ledger")?.clone();
            let progress = &mut next.streams[stream];
            let receipt = progress.receipts.back_mut().context("admitted receipt")?;
            receipt.completed += 1;
            if receipt.completed == receipt.operations {
                progress.handled = receipt.sequence;
            }
            let item = delivery_item(input, &candidate, &identity, index, operation, id.clone());
            let outcome = match &mut target {
                DeliveryTarget::External(handler) => match handler.handle(item).await {
                    Ok(()) => DeliveryAttempt::Complete,
                    Err(error) => DeliveryAttempt::Failed(error),
                },
                DeliveryTarget::Transactional(handler) => {
                    self.transactional_attempt(item, *handler, &next).await?
                }
            };
            if let DeliveryAttempt::Failed(source) = outcome {
                // An external handler that settled the operation as skipped
                // has recorded the skip with any destination progress, so the
                // ledger advances past it like a completed operation.
                if self.mode == DeliveryMode::External && settled_skip(&source) {
                    log::warn!(
                        "delivery operation {id} skipped: {}",
                        drasi_contracts::ErrorChain(&source)
                    );
                    skipped = Some(match skipped {
                        Some((count, first)) => (count + 1, first),
                        None => (1, source),
                    });
                } else {
                    return Err(DeliveryError::Handling { id, source }.into());
                }
            }
            match self.mode {
                DeliveryMode::External => self.save(next).await?,
                DeliveryMode::Transactional => self.ledger = Some(next),
            }
        }
        match skipped {
            None => Ok(()),
            Some((skipped, first)) => {
                Err(DeliveryFailure::permanent(DeliveryError::Skipped { skipped, first }).into())
            }
        }
    }

    /// Validate and identify a batch without changing progress or invoking effects.
    pub fn batch_identity(&self, input: &InputEnvelope) -> anyhow::Result<DeliveryBatchIdentity> {
        DeliveryBatchIdentity::for_input(&self.scope, input, &self.codec)
    }

    // INVARIANT: nonempty receipts
    #[allow(clippy::expect_used)]
    pub async fn progress(&mut self) -> anyhow::Result<Vec<DeliveryProgress>> {
        self.load().await?;
        Ok(self
            .ledger
            .as_ref()
            .context("loaded ledger")?
            .streams
            .iter()
            .map(|stream| {
                let latest = stream.receipts.back().expect("nonempty receipts");
                DeliveryProgress {
                    port: stream.port.clone(),
                    stream: stream.stream.clone(),
                    handled_sequence: stream.handled,
                    latest_sequence: latest.sequence,
                    completed_operations: latest.completed,
                    operations: latest.operations,
                }
            })
            .collect())
    }

    /// Erases this subscriber's progress ledger and its transactional business
    /// state in one commit, for the deletion of the subscriber. Idempotent: a
    /// retried disposal erases again.
    pub async fn erase(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.transaction.recovery_required(),
            "delivery progress requires cleanup and reconstruction"
        );
        let resources = self.transaction.resources();
        let outbox = resources.outbox_writer().context("validated outbox")?;
        let elements = resources.indexes().element_index.clone();
        let key = self.metadata_key();
        self.transaction
            .run(async {
                outbox.clear(&key).await?;
                elements.clear().await?;
                Ok(())
            })
            .await?;
        self.ledger = None;
        Ok(())
    }

    /// Erases this subscriber's transactional business state and keeps its
    /// progress ledger, for a reset that builds the subscriber as a new one
    /// while it reads on from where it was (7.3). Idempotent.
    pub async fn erase_business_state(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.transaction.recovery_required(),
            "delivery progress requires cleanup and reconstruction"
        );
        let elements = self.transaction.resources().indexes().element_index.clone();
        self.transaction
            .run(async {
                elements.clear().await?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn shutdown(&mut self) -> anyhow::Result<()> {
        self.transaction.shutdown().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Whether `owner`'s delivery progress stored in `indexes` has a delivery
/// whose operations are not all confirmed. Erasing it would lose the record
/// of an unfinished delivery, so pruning keeps it.
pub(crate) async fn holds_unconfirmed_deliveries(
    transaction: &Transaction,
    owner: &crate::graph::ComponentId,
) -> anyhow::Result<bool> {
    let Some(outbox) = transaction.resources().outbox_writer().cloned() else {
        return Ok(false);
    };
    let key =
        drasi_core::interface::OutputPartition::Component(owner.clone()).metadata(METADATA_KEY);
    let records = transaction
        .run(async {
            Ok(match outbox.read_latest_sequence(&key).await? {
                Some(_) => outbox.read_from(&key, 0).await?,
                None => Vec::new(),
            })
        })
        .await?;
    let Some((_, bytes)) = records.last() else {
        return Ok(false);
    };
    let ledger: Ledger = serde_json::from_slice(bytes).map_err(DeliveryError::Decode)?;
    Ok(ledger.streams.iter().any(|stream| {
        stream
            .receipts
            .back()
            .is_some_and(|receipt| receipt.completed < receipt.operations)
    }))
}

/// Stores `owner`'s delivery progress with one delivery of which
/// `completed` of `operations` are confirmed.
#[cfg(test)]
pub(crate) async fn stage_delivery_progress(
    indexes: IndexBundle,
    owner: &crate::graph::ComponentId,
    completed: usize,
    operations: usize,
) -> anyhow::Result<()> {
    let stream = StreamId::try_new("producer/out")?;
    let ledger = Ledger {
        version: 1,
        scope: DeliveryScope::new("scope".into(), "graph".into(), owner.clone())?,
        mode: DeliveryMode::External,
        streams: vec![StreamProgress {
            port: PortId::try_new("in")?,
            stream: stream.clone(),
            producer: Producer::Graph(crate::graph::GraphProducerIdentity::new(
                "scope".into(),
                "graph".into(),
                crate::test_fixtures::component_id(9002),
                stream,
                1,
                true,
            )?),
            handled: u64::from(completed == operations),
            receipts: VecDeque::from([Receipt {
                sequence: 1,
                digest: [0; 32],
                operations,
                completed,
            }]),
        }],
    };
    let bytes = serde_json::to_vec(&ledger)?;
    let transaction = Transaction::try_new(indexes)?;
    let outbox = transaction
        .resources()
        .outbox_writer()
        .context("validated outbox")?
        .clone();
    let key =
        drasi_core::interface::OutputPartition::Component(owner.clone()).metadata(METADATA_KEY);
    transaction
        .run(async {
            outbox.append(&key, 1, &bytes).await?;
            Ok(())
        })
        .await?;
    transaction.shutdown().await?;
    Ok(())
}
