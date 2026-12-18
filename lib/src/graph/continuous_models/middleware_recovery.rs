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

use anyhow::Context as _;
use std::{
    collections::{BTreeMap, VecDeque},
    future::Future,
    num::NonZeroUsize,
    sync::Arc,
};

use bytes::Bytes;
use drasi_core::{
    graph::{IndexBundle, Transaction},
    interface::{CheckpointKey, ElementIndex, IndexError, OutputPartition, SourceCheckpoint},
    middleware::SourceMiddlewarePipeline,
    models::SourceChange,
};
use serde::{Deserialize, Serialize};

use crate::graph::{
    recovery::producer_progress::{GraphInputProgress, QueryInputOwner, INPUT_OWNER_PREFIX},
    ChangeEnvelope, ComponentId, EnvelopeCodec, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, MiddlewareModelDefinition, OutputEnvelope, Schema, SourceProgressKey,
    SourceProgressSnapshot, StreamId,
};

const CONFIGURATION: &str = "\0computation:middleware-configuration:v1";
const HEAD: &str = "\0computation:middleware-head:v1";
const EMISSION: &str = "\0computation:middleware-emission:v1";
const CONFIRMED: &str = "\0computation:middleware-confirmed:v1";
const JOURNAL: &str = "computation:middleware-output:v1";
const INPUT_OUTPUT_PREFIX: &str = "\0computation:middleware-input-output:v1:";
const QUERY_INPUT_OWNER_PREFIX: &str = "\0computation:transform-query-input:v1:";
const MAX_ENVELOPE_BYTES: usize = 64 * 1024 * 1024;

/// Durable middleware owns an isolated atomic bundle within this graph scope.
/// Capacity counts transformed input batches, including empty progress batches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableMiddlewareOptions {
    pub graph_id: String,
    pub outbox_capacity: NonZeroUsize,
}

#[derive(Debug, thiserror::Error)]
pub enum MiddlewareRecoveryError {
    #[error("middleware retention is full; deliver and confirm pending output before retrying")]
    RetentionExhausted,
    #[error("durable middleware configuration or ownership changed; use a separate empty scope")]
    ConfigurationChanged,
    #[error("inconsistent durable middleware state: {0}")]
    Inconsistent(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    version: u32,
    definition: serde_json::Value,
    identity: GraphProducerIdentity,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputReceipt {
    key: CheckpointKey,
    sequence: u64,
    position: Option<Vec<u8>>,
    changes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    envelope: Option<Vec<u8>>,
}

impl InputReceipt {
    fn new(progress: &GraphInputProgress, changes: &[SourceChange]) -> anyhow::Result<Self> {
        let changes = rmp_serde::to_vec_named(changes)?;
        anyhow::ensure!(
            changes.len() <= MAX_ENVELOPE_BYTES,
            "middleware input exceeds the retained envelope size limit"
        );
        Ok(Self {
            key: progress.key.clone(),
            sequence: progress.sequence,
            position: progress.position.as_ref().map(|position| position.to_vec()),
            changes,
            envelope: None,
        })
    }

    fn from_envelope(
        progress: &GraphInputProgress,
        input: &ChangeEnvelope,
        codec: &EnvelopeCodec,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            key: progress.key.clone(),
            sequence: progress.sequence,
            position: progress.position.as_ref().map(|position| position.to_vec()),
            changes: Vec::new(),
            envelope: Some(codec.encode(input)?.to_vec()),
        })
    }

    fn matches(&self, candidate: &Self, codec: &EnvelopeCodec) -> anyhow::Result<bool> {
        if self.key != candidate.key
            || self.sequence != candidate.sequence
            || self.position != candidate.position
        {
            return Ok(false);
        }
        match (&self.envelope, &candidate.envelope) {
            (Some(previous), Some(current)) => {
                let previous = codec.decode(previous)?;
                let current = codec.decode(current)?;
                Ok(previous.changes().schema() == current.changes().schema()
                    && previous.changes().operations() == current.changes().operations())
            }
            (None, None) => Ok(rmp_serde::from_slice::<Vec<SourceChange>>(&self.changes)?
                == rmp_serde::from_slice::<Vec<SourceChange>>(&candidate.changes)?),
            _ => Ok(false),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalRecord {
    version: u32,
    input: InputReceipt,
    envelope: Vec<u8>,
}

struct RetainedOutput {
    input: InputReceipt,
    logical_sequence: u64,
    envelope: ChangeEnvelope,
}

struct Recovered {
    identity: GraphProducerIdentity,
    head: u64,
    emission: u64,
    confirmed: u64,
    retained: VecDeque<RetainedOutput>,
    checkpoints: BTreeMap<SourceProgressKey, SourceCheckpoint>,
    transport_sequences: BTreeMap<StreamId, u64>,
    bindings: crate::graph::OutputBindings,
}

/// Shared commit/replay ownership for durable middleware and transactional sequences.
/// Existing middleware journal keys and record encodings remain readable.
pub(in crate::graph) struct TransformStore {
    pub transaction: Arc<Transaction>,
    pub bindings: Arc<crate::graph::output::bindings::OutputBindingState>,
    options: DurableMiddlewareOptions,
    scope: String,
    id: ComponentId,
    output_stream: StreamId,
    output_schema: Arc<Schema>,
    configuration: serde_json::Value,
    codec: EnvelopeCodec,
    state: Option<Recovered>,
    /// The producer streams whose connection provides `persistence`.
    journaled: std::collections::BTreeSet<StreamId>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct TransformOperationError(#[source] anyhow::Error);

fn index_error(error: anyhow::Error) -> IndexError {
    // A carrier keeps the original typed cause in the source chain.
    IndexError::Other(Box::new(TransformOperationError(error)))
}

impl TransformStore {
    pub(crate) fn options(&self) -> &DurableMiddlewareOptions {
        &self.options
    }

    pub(crate) fn new(
        indexes: IndexBundle,
        definition: &MiddlewareModelDefinition,
        options: DurableMiddlewareOptions,
        scope: String,
    ) -> anyhow::Result<Self> {
        crate::graph::validate_identifier("middleware graph", &options.graph_id)?;
        crate::graph::validate_identifier("middleware construction scope", &scope)?;
        indexes.atomic_result_transaction()?;
        anyhow::ensure!(
            indexes.cleanup().is_some(),
            "durable middleware requires an explicit asynchronous cleanup owner"
        );
        anyhow::ensure!(
            indexes
                .checkpoint_store()
                .is_some_and(|store| store.is_persistent()),
            "durable middleware requires persistent checkpoints and indexes"
        );
        let configuration = serde_json::to_value((
            1u32,
            super::middleware::TRANSACTIONAL_MIDDLEWARE_KIND,
            "1",
            &scope,
            &options,
            definition.id.as_str(),
            definition.output_stream.as_str(),
            &definition.middleware,
            &definition.pipeline,
        ))?;
        Self::configured(
            indexes,
            definition.id.clone(),
            definition.output_stream.clone(),
            options,
            scope,
            configuration,
            GraphChangeCodec::schema(),
            vec![GraphChangeCodec::schema()],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn configured(
        indexes: IndexBundle,
        id: ComponentId,
        output_stream: StreamId,
        options: DurableMiddlewareOptions,
        scope: String,
        configuration: serde_json::Value,
        output_schema: Arc<Schema>,
        schemas: Vec<Arc<Schema>>,
    ) -> anyhow::Result<Self> {
        crate::graph::validate_identifier("continuous model graph", &options.graph_id)?;
        crate::graph::validate_identifier("continuous model construction scope", &scope)?;
        indexes.atomic_result_transaction()?;
        anyhow::ensure!(
            indexes.cleanup().is_some(),
            "durable continuous model requires a cleanup owner"
        );
        anyhow::ensure!(
            indexes
                .checkpoint_store()
                .is_some_and(|store| store.is_persistent()),
            "durable continuous model requires persistent transactional storage"
        );
        let mut codec =
            EnvelopeCodec::new(const { NonZeroUsize::new(MAX_ENVELOPE_BYTES).expect("limit") });
        for schema in schemas {
            codec.register_schema(schema)?;
        }
        Ok(Self {
            transaction: Arc::new(Transaction::try_new(indexes)?),
            bindings: crate::graph::output::bindings::OutputBindingState::new(Arc::new(
                std::sync::atomic::AtomicBool::new(false),
            )),
            options,
            scope,
            id,
            output_stream,
            output_schema,
            configuration,
            codec,
            state: None,
            journaled: std::collections::BTreeSet::new(),
        })
    }

    pub(crate) fn graph_id(&self) -> &str {
        &self.options.graph_id
    }

    pub(crate) fn elements(&self) -> Arc<dyn ElementIndex> {
        self.transaction.resources().indexes().element_index.clone()
    }

    fn state(&self) -> anyhow::Result<&Recovered> {
        self.state
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("middleware recovery has not completed"))
    }

    pub(crate) fn pending(&self) -> anyhow::Result<VecDeque<u64>> {
        let state = self.state()?;
        Ok(state
            .retained
            .iter()
            .filter(|entry| entry.logical_sequence > state.confirmed)
            .map(|entry| entry.logical_sequence)
            .collect())
    }

    pub(crate) fn progress(&self) -> anyhow::Result<SourceProgressSnapshot> {
        Ok(SourceProgressSnapshot {
            ready: true,
            admitting: true,
            recovered: true,
            persistent: true,
            checkpoints: self.state()?.checkpoints.clone(),
            transport_sequences: self.state()?.transport_sequences.clone(),
            ..Default::default()
        })
    }

    /// Recovers the durable state; a new output identity takes `incarnation`,
    /// the one the graph assigned the output. `journaled` are the producer
    /// streams whose connection provides `persistence` at this activation.
    pub(crate) async fn recover(
        &mut self,
        incarnation: u64,
        journaled: std::collections::BTreeSet<StreamId>,
    ) -> anyhow::Result<()> {
        self.journaled = journaled;
        self.transaction.quiesce().await?;
        let recovered = self
            .transaction
            .run(async {
                self.load(incarnation)
                    .await
                    .map_err(index_error)
                    .map_err(Into::into)
            })
            .await?;
        self.bindings.publish(
            recovered.bindings.clone(),
            recovered.head > recovered.confirmed,
        )?;
        self.state = Some(recovered);
        Ok(())
    }

    async fn load(&self, incarnation: u64) -> anyhow::Result<Recovered> {
        let resources = self.transaction.resources();
        let checkpoint = resources
            .checkpoint_store()
            .context("validated checkpoint")?;
        let outbox = resources.outbox_writer().context("validated outbox")?;
        let saved = checkpoint.read_all_checkpoints().await?;
        let marker = |name: &str| CheckpointKey::Metadata(name.to_owned());
        let bindings = crate::graph::OutputBindings::load(
            saved.get(&marker(crate::graph::output::bindings::CHECKPOINT)),
        )?;
        bindings.validate_progress(
            saved
                .get(&marker(HEAD))
                .and_then(|head| head.source_position.as_ref()),
        )?;
        let output = OutputPartition::Component(self.id.clone());
        let journal = output.metadata(JOURNAL);
        let entries = outbox.read_from(&journal, 0).await?;
        let (identity, head, emission, confirmed) = if let Some(config) =
            saved.get(&marker(CONFIGURATION))
        {
            let config: Configuration = serde_json::from_slice(
                config
                    .source_position
                    .as_deref()
                    .filter(|_| config.sequence == 1)
                    .ok_or_else(|| anyhow::anyhow!("invalid middleware configuration marker"))?,
            )?;
            config.identity.validate()?;
            if config.version != 1
                || config.definition != self.configuration
                || config.identity.construction_scope() != self.scope
                || config.identity.graph_id() != self.options.graph_id
                || config.identity.component_id() != &self.id
                || config.identity.stream() != &self.output_stream
                || !config.identity.persistent()
            {
                return Err(MiddlewareRecoveryError::ConfigurationChanged.into());
            }
            let number = |key| -> anyhow::Result<u64> {
                Ok(saved
                    .get(&marker(key))
                    .filter(|checkpoint| key == HEAD || checkpoint.source_position.is_none())
                    .ok_or_else(|| anyhow::anyhow!("missing middleware sequence marker"))?
                    .sequence)
            };
            (
                config.identity,
                number(HEAD)?,
                number(EMISSION)?,
                number(CONFIRMED)?,
            )
        } else {
            anyhow::ensure!(
                saved.is_empty()
                    && entries.is_empty()
                    && checkpoint.read_config_hash().await?.is_none()
                    && checkpoint.read_result_sequence(&output).await?.is_none()
                    && outbox.read_from(&output, 0).await?.is_empty()
                    && resources
                        .live_results_writer()
                        .context("validated projection")?
                        .read_snapshot(&self.id)
                        .await?
                        .is_empty(),
                "refusing to adopt unowned or another component's index storage"
            );
            let identity = GraphProducerIdentity::new(
                self.scope.clone(),
                self.options.graph_id.clone(),
                self.id.clone(),
                self.output_stream.clone(),
                incarnation,
                true,
            )?;
            let bytes = Bytes::from(serde_json::to_vec(&Configuration {
                version: 1,
                definition: self.configuration.clone(),
                identity: identity.clone(),
            })?);
            checkpoint
                .stage_checkpoint(
                    &drasi_core::interface::CheckpointKey::Metadata(CONFIGURATION.to_owned()),
                    1,
                    Some(&bytes),
                )
                .await?;
            for key in [HEAD, EMISSION, CONFIRMED] {
                checkpoint.stage_checkpoint(&marker(key), 0, None).await?;
            }
            (identity, 0, 0, 0)
        };
        anyhow::ensure!(
            emission >= head && confirmed <= head,
            "invalid middleware high-watermarks"
        );
        anyhow::ensure!(
            entries.len() <= self.options.outbox_capacity.get(),
            "middleware journal exceeds configured retention"
        );
        let mut retained = VecDeque::new();
        let mut previous = None;
        let mut previous_emission = None;
        for (logical_sequence, bytes) in entries {
            let record: JournalRecord = serde_json::from_slice(&bytes)?;
            let envelope = self.codec.decode(&record.envelope)?;
            let progress = GraphProducerProgress::from_envelope(&envelope)?
                .ok_or_else(|| anyhow::anyhow!("retained middleware output has no identity"))?;
            anyhow::ensure!(
                record.version == 1
                    && progress.identity() == &identity
                    && progress.sequence() == logical_sequence
                    && envelope.system().sequence() <= emission
                    && envelope.system().sequence() >= logical_sequence
                    && previous_emission
                        .is_none_or(|previous| envelope.system().sequence() > previous)
                    && envelope.id()
                        == &crate::graph::emission_id(
                            &self.output_stream,
                            envelope.system().sequence()
                        )?
                    && envelope.lineage().is_some()
                    && logical_sequence <= head
                    && previous.map_or(
                        logical_sequence.saturating_sub(1) <= confirmed,
                        |previous: u64| previous.checked_add(1) == Some(logical_sequence)
                    ),
                "inconsistent middleware journal identity or sequence"
            );
            crate::graph::query::progress_identity(&record.input.key)?;
            let input = saved
                .get(&record.input.key)
                .ok_or_else(|| anyhow::anyhow!("middleware output has no committed input"))?;
            anyhow::ensure!(
                input.sequence >= record.input.sequence,
                "middleware output is ahead of committed input"
            );
            if let Some(input) = &record.input.envelope {
                self.codec.decode(input)?;
            } else {
                let _: Vec<SourceChange> = rmp_serde::from_slice(&record.input.changes)?;
            }
            crate::graph::validate_schema(
                self.output_schema.descriptor(),
                envelope.changes().schema(),
            )?;
            retained.push_back(RetainedOutput {
                input: record.input,
                logical_sequence,
                envelope,
            });
            previous = Some(logical_sequence);
            previous_emission = retained
                .back()
                .map(|entry| entry.envelope.system().sequence());
        }
        anyhow::ensure!(
            previous == (head != 0).then_some(head),
            "middleware journal does not reach its committed head"
        );
        let mut checkpoints = BTreeMap::new();
        let mut transport_sequences = BTreeMap::new();
        for (key, checkpoint) in &saved {
            if key.is_progress() {
                let mapping = saved
                    .get(&key.associated(INPUT_OUTPUT_PREFIX))
                    .ok_or_else(|| {
                        anyhow::anyhow!("middleware input has no committed output identity")
                    })?;
                anyhow::ensure!(
                    mapping.sequence > 0
                        && mapping.sequence <= head
                        && mapping.source_position.is_none(),
                    "invalid middleware committed input/output identity"
                );
                if let Some(entry) = retained
                    .iter()
                    .find(|entry| entry.logical_sequence == mapping.sequence)
                {
                    anyhow::ensure!(
                        entry.input.key == *key
                            && entry.input.sequence == checkpoint.sequence
                            && entry.input.position.as_deref()
                                == checkpoint.source_position.as_deref(),
                        "middleware input checkpoint contradicts retained output"
                    );
                } else {
                    anyhow::ensure!(
                        mapping.sequence <= confirmed
                            && retained
                                .front()
                                .is_some_and(|entry| mapping.sequence < entry.logical_sequence),
                        "middleware input's unconfirmed output is missing"
                    );
                }
                checkpoints.insert(
                    crate::graph::query::progress_identity(key)?,
                    checkpoint.clone(),
                );
            } else if key
                .associated_checkpoint(
                    crate::graph::recovery::producer_progress::INPUT_TRANSPORT_PREFIX,
                )
                .is_some()
            {
                transport_sequences.insert(
                    crate::graph::recovery::producer_progress::transport_identity(key, checkpoint)?,
                    checkpoint.sequence,
                );
            } else if let Some(input) = key.associated_checkpoint(INPUT_OWNER_PREFIX) {
                let (owner, stamped) =
                    crate::graph::recovery::producer_progress::recorded_owner(checkpoint)
                        .map_err(|_| anyhow::anyhow!("invalid middleware input owner marker"))?;
                // A volatile producer is recorded only for an input that
                // reached the store through a journal (M1.a): the input's
                // durability was checked when it was committed. The graph's
                // stamp orders progress that may be kept under its source.
                anyhow::ensure!(
                    input == &crate::graph::query::progress_key(owner.stream(), None)
                        && (stamped || saved.contains_key(input)),
                    "middleware input owner does not match its committed stream"
                );
            } else if let Some(input) = key.associated_checkpoint(QUERY_INPUT_OWNER_PREFIX) {
                let owner: QueryInputOwner = serde_json::from_slice(
                    checkpoint
                        .source_position
                        .as_deref()
                        .filter(|_| checkpoint.sequence == 1)
                        .ok_or_else(|| {
                            anyhow::anyhow!("invalid transactional query input owner")
                        })?,
                )?;
                owner.validate(true)?;
                anyhow::ensure!(
                    input.is_progress() && saved.contains_key(input),
                    "query input owner has no committed position"
                );
            } else {
                anyhow::ensure!(
                    key.metadata_name().is_some_and(|name| [
                        CONFIGURATION,
                        HEAD,
                        EMISSION,
                        CONFIRMED,
                        crate::graph::output::bindings::CHECKPOINT
                    ]
                    .contains(&name))
                        || key
                            .associated_checkpoint(INPUT_OUTPUT_PREFIX)
                            .is_some_and(|input| input.is_progress() && saved.contains_key(input)),
                    "middleware storage contains another component's checkpoint"
                );
            }
        }
        Ok(Recovered {
            identity,
            head,
            emission,
            confirmed,
            retained,
            checkpoints,
            transport_sequences,
            bindings,
        })
    }

    pub(crate) async fn bind_output_destinations(
        &mut self,
        bindings: &crate::graph::OutputBindings,
    ) -> anyhow::Result<()> {
        bindings.validate_transaction(&self.transaction)?;
        let state = self.state()?;
        let pending = state.head > state.confirmed;
        let head = state.head;
        state.bindings.validate_change(bindings, pending)?;
        if &state.bindings == bindings {
            self.state.as_mut().context("recovered")?.bindings = bindings.clone();
            return Ok(());
        }
        let bytes = bindings.encode()?;
        let checkpoint = self
            .transaction
            .resources()
            .checkpoint_store()
            .context("checkpoint")?;
        self.transaction
            .run(async {
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(
                            crate::graph::output::bindings::CHECKPOINT.to_owned(),
                        ),
                        1,
                        Some(&bytes),
                    )
                    .await?;
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(HEAD.to_owned()),
                        head,
                        bindings.fingerprint(),
                    )
                    .await?;
                Ok(())
            })
            .await?;
        self.state.as_mut().context("recovered")?.bindings = bindings.clone();
        self.bindings.publish(bindings.clone(), pending)?;
        Ok(())
    }

    pub(crate) async fn replay(&mut self, logical_sequence: u64) -> anyhow::Result<ChangeEnvelope> {
        let state = self.state()?;
        let entry = state
            .retained
            .iter()
            .find(|entry| entry.logical_sequence == logical_sequence)
            .ok_or_else(|| anyhow::anyhow!("pending middleware output is unavailable"))?;
        let emission = state
            .emission
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("middleware emission sequence exhausted"))?;
        let envelope = entry.envelope.reemit(emission)?;
        let checkpoint = self
            .transaction
            .resources()
            .checkpoint_store()
            .context("checkpoint")?;
        self.transaction
            .run(async {
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(EMISSION.to_owned()),
                        emission,
                        None,
                    )
                    .await?;
                Ok(())
            })
            .await?;
        self.state.as_mut().context("recovered")?.emission = emission;
        Ok(envelope)
    }

    pub(crate) async fn process(
        &mut self,
        input: &ChangeEnvelope,
        changes: Vec<SourceChange>,
        pipeline: &SourceMiddlewarePipeline,
        progress_owner: Option<&crate::graph::QuerySourceProgress>,
    ) -> anyhow::Result<Option<ChangeEnvelope>> {
        let progress = GraphInputProgress::from_envelope(input)?
            .with_subscriber_boundary(input, progress_owner)?;
        let receipt = InputReceipt::new(&progress, &changes)?;
        let stream = self.output_stream.clone();
        self.process_with(
            progress,
            receipt,
            None,
            progress_owner,
            |elements, emission| async move {
                let mut output = Vec::new();
                for change in changes {
                    let transformed = pipeline.process(change, elements.clone()).await?;
                    crate::graph::continuous_models::middleware::remember(
                        elements.as_ref(),
                        &transformed,
                    )
                    .await?;
                    output.extend(transformed);
                }
                Ok(GraphChangeCodec::derive_changes(
                    input, &output, stream, emission,
                )?)
            },
        )
        .await
    }

    pub(crate) async fn process_envelope<F, Fut>(
        &mut self,
        input: &ChangeEnvelope,
        progress_owner: Option<&crate::graph::QuerySourceProgress>,
        transform: F,
    ) -> anyhow::Result<Option<ChangeEnvelope>>
    where
        F: FnOnce(Arc<dyn ElementIndex>, u64) -> Fut + Send,
        Fut: Future<Output = anyhow::Result<ChangeEnvelope>> + Send,
    {
        let (progress, owner) =
            GraphInputProgress::from_processing_input(input, progress_owner, None)?;
        if let Some(owner) = &owner {
            owner.validate(true)?;
        }
        let progress = progress.with_subscriber_boundary(input, progress_owner)?;
        let receipt = InputReceipt::from_envelope(&progress, input, &self.codec)?;
        self.process_with(progress, receipt, owner, progress_owner, transform)
            .await
    }

    async fn process_with<F, Fut>(
        &mut self,
        mut progress: GraphInputProgress,
        receipt: InputReceipt,
        query_owner: Option<QueryInputOwner>,
        progress_owner: Option<&crate::graph::QuerySourceProgress>,
        transform: F,
    ) -> anyhow::Result<Option<ChangeEnvelope>>
    where
        F: FnOnce(Arc<dyn ElementIndex>, u64) -> Fut + Send,
        Fut: Future<Output = anyhow::Result<ChangeEnvelope>> + Send,
    {
        anyhow::ensure!(
            progress.position.as_ref().is_none_or(|position| {
                position.len() <= drasi_contracts::MAX_SOURCE_POSITION_BYTES
            }),
            "middleware source position exceeds the supported checkpoint limit"
        );
        let checkpoint = self
            .transaction
            .resources()
            .checkpoint_store()
            .context("checkpoint")?;
        let journaled = self.journaled.contains(progress.stream());
        let saved = progress
            .validate(checkpoint.as_ref(), true, journaled)
            .await?;
        let owner_key = progress.key.associated(QUERY_INPUT_OWNER_PREFIX);
        let previous_owner = checkpoint.read_checkpoint(&owner_key).await?;
        match (&query_owner, previous_owner) {
            (Some(current), Some(previous)) => {
                let previous: QueryInputOwner = serde_json::from_slice(
                    previous
                        .source_position
                        .as_deref()
                        .filter(|_| previous.sequence == 1)
                        .ok_or_else(|| anyhow::anyhow!("invalid saved query input owner"))?,
                )?;
                previous.validate(true)?;
                anyhow::ensure!(
                    &previous == current,
                    "query input identity or reset generation changed"
                );
            }
            (Some(_), None) => anyhow::ensure!(
                saved.is_none(),
                "query input has no verified prior identity"
            ),
            (None, Some(_)) => anyhow::bail!("input omitted its saved query identity"),
            (None, None) => {}
        }
        if query_owner.is_some()
            && saved
                .as_ref()
                .is_none_or(|saved| progress.sequence > saved.sequence)
        {
            anyhow::ensure!(
                saved
                    .as_ref()
                    .map_or(Some(1), |saved| saved.sequence.checked_add(1))
                    == Some(progress.sequence),
                "transaction query input has a missing result; replay it before continuing"
            );
        }
        let positioned = progress_owner
            .map(|owner| owner.position_handled(&progress, saved.as_ref()))
            .transpose()?
            .flatten();
        let duplicate = positioned.unwrap_or_else(|| {
            saved
                .as_ref()
                .is_some_and(|saved| saved.sequence >= progress.sequence)
        });
        if duplicate {
            let replay_sequence = self
                .state()?
                .retained
                .iter()
                .find(|entry| {
                    entry.input.key == progress.key && entry.input.sequence == progress.sequence
                })
                .map(|entry| {
                    anyhow::ensure!(
                        entry.input.matches(&receipt, &self.codec)?,
                        "replayed middleware input changed its committed contents or position"
                    );
                    Ok::<_, anyhow::Error>(entry.logical_sequence)
                })
                .transpose()?;
            if progress.needs_transport_update(checkpoint.as_ref()).await? {
                self.transaction
                    .run(async {
                        progress.stage_transport(checkpoint.as_ref()).await?;
                        Ok(())
                    })
                    .await?;
                progress.record_transport(
                    &mut self
                        .state
                        .as_mut()
                        .context("recovered")?
                        .transport_sequences,
                );
            }
            if let Some(sequence) = replay_sequence {
                return self.replay(sequence).await.map(Some);
            }
            // Only confirmed entries may be evicted. Their durable outgoing
            // pipes, rather than a second middleware evaluation, own redelivery.
            return Ok(None);
        }
        let state = self.state()?;
        let logical_sequence = state
            .head
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("middleware logical output sequence exhausted"))?;
        let emission = state
            .emission
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("middleware emission sequence exhausted"))?;
        let retain_from = logical_sequence
            .saturating_sub(self.options.outbox_capacity.get() as u64)
            .saturating_add(1);
        if retain_from.saturating_sub(1) > state.confirmed {
            return Err(MiddlewareRecoveryError::RetentionExhausted.into());
        }
        let elements = self.elements();
        let reservations = if state.bindings.has_shared() {
            Some(state.bindings.reserve().await?)
        } else {
            None
        };
        let operation = async {
            let prepared: anyhow::Result<ChangeEnvelope> = async {
                let mut envelope = transform(elements, emission).await?;
                crate::graph::validate_schema(
                    self.output_schema.descriptor(),
                    envelope.changes().schema(),
                )?;
                anyhow::ensure!(
                    envelope.system().stream() == &self.output_stream
                        && envelope.system().sequence() == emission
                        && envelope.id()
                            == &crate::graph::emission_id(&self.output_stream, emission)?,
                    "transaction output does not match its reserved emission"
                );
                GraphProducerProgress::annotate(&mut envelope, &state.identity, logical_sequence)?;
                let bytes = serde_json::to_vec(&JournalRecord {
                    version: 1,
                    input: receipt.clone(),
                    envelope: self.codec.encode(&envelope)?.to_vec(),
                })?;
                self.transaction
                    .resources()
                    .outbox_writer()
                    .context("outbox")?
                    .append_and_trim(
                        &OutputPartition::Component(self.id.clone()).metadata(JOURNAL),
                        logical_sequence,
                        &bytes,
                        retain_from,
                    )
                    .await?;
                progress.stage(checkpoint.as_ref()).await?;
                if let Some(owner) = &query_owner {
                    let bytes = Bytes::from(serde_json::to_vec(owner)?);
                    checkpoint
                        .stage_checkpoint(&owner_key, 1, Some(&bytes))
                        .await?;
                }
                checkpoint
                    .stage_checkpoint(
                        &progress.key.associated(INPUT_OUTPUT_PREFIX),
                        logical_sequence,
                        None,
                    )
                    .await?;
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(HEAD.to_owned()),
                        logical_sequence,
                        state.bindings.fingerprint(),
                    )
                    .await?;
                checkpoint
                    .stage_checkpoint(
                        &drasi_core::interface::CheckpointKey::Metadata(EMISSION.to_owned()),
                        emission,
                        None,
                    )
                    .await?;
                Ok(envelope)
            }
            .await;
            prepared.map_err(index_error).map_err(Into::into)
        };
        let envelope = if let Some(reservations) = reservations {
            self.transaction
                .run_with_mutations(async {
                    let envelope = operation.await?;
                    let mutations = reservations
                        .mutations(Some(&envelope))
                        .map_err(index_error)?;
                    Ok((envelope, mutations))
                })
                .await?
        } else {
            self.transaction.run(operation).await?
        };
        let state = self.state.as_mut().context("recovered")?;
        state.head = logical_sequence;
        state.emission = emission;
        self.bindings.pending(true);
        while state
            .retained
            .front()
            .is_some_and(|entry| entry.logical_sequence < retain_from)
        {
            state.retained.pop_front();
        }
        state.retained.push_back(RetainedOutput {
            input: receipt,
            logical_sequence,
            envelope: envelope.clone(),
        });
        progress.record_transport(&mut state.transport_sequences);
        state.checkpoints.insert(
            progress.identity,
            SourceCheckpoint::new(progress.sequence, progress.position),
        );
        Ok(Some(envelope))
    }

    pub(crate) async fn confirm(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        let state = self.state()?;
        let mut confirmed = state.confirmed;
        for output in outputs {
            let progress = GraphProducerProgress::from_envelope(&output.envelope)?
                .ok_or_else(|| anyhow::anyhow!("middleware delivery omitted producer progress"))?;
            anyhow::ensure!(
                output.port.as_str() == "out"
                    && progress.identity() == &state.identity
                    && output.envelope.system().sequence() <= state.emission
                    && progress.sequence() <= state.head,
                "middleware delivery confirmation belongs to another output"
            );
            if progress.sequence() > confirmed {
                anyhow::ensure!(
                    confirmed.checked_add(1) == Some(progress.sequence()),
                    "middleware delivery confirmation would skip pending output"
                );
                confirmed = progress.sequence();
            }
        }
        if confirmed != state.confirmed {
            let checkpoint = self
                .transaction
                .resources()
                .checkpoint_store()
                .context("checkpoint")?;
            self.transaction
                .run(async {
                    checkpoint
                        .stage_checkpoint(
                            &drasi_core::interface::CheckpointKey::Metadata(CONFIRMED.to_owned()),
                            confirmed,
                            None,
                        )
                        .await?;
                    Ok(())
                })
                .await?;
            self.state.as_mut().context("recovered")?.confirmed = confirmed;
            self.bindings.pending(self.state()?.head > confirmed);
        }
        Ok(())
    }
}
