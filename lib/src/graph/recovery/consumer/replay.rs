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

//! `QueryReplayTransformer` and its factory: replaying query results from a consumer's checkpoint.

use super::*;

pub(super) fn read_cursor(
    cursor: &RwLock<Option<ConsumerCheckpoint>>,
) -> anyhow::Result<Option<ConsumerCheckpoint>> {
    Ok(cursor.read_checked("consumer replay cursor")?.clone())
}

pub(super) struct ReplayWakeup {
    pub(super) results: Arc<dyn QueryRecoveryReader>,
    pub(super) pending: Arc<AtomicBool>,
    pub(super) cursor: Arc<RwLock<Option<ConsumerCheckpoint>>>,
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
    pub(super) descriptor: ComponentDescriptor,
    pub(super) query_id: crate::ComponentId,
    pub(super) results: Arc<dyn QueryRecoveryReader>,
    pub(super) progress: Arc<dyn DeliveryProgressStore>,
    pub(super) policy: ConsumerRecoveryPolicy,
    pub(super) stream: StreamId,
    pub(super) pending: Arc<AtomicBool>,
    pub(super) cursor: Arc<RwLock<Option<ConsumerCheckpoint>>>,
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

    pub(super) async fn forward(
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

    pub(super) fn validate_envelope(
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

    pub(super) async fn decision(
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

    pub(super) async fn recover(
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

    pub(super) async fn publish_cursor(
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

pub struct QueryReplayFactory {
    pub(super) descriptor: crate::graph::FactoryDescriptor,
}

/// The kind of a query's replay source.
pub(crate) const LIB_QUERY_REPLAY: &str = "drasi.lib/query-replay";

/// The settings a definition writes and those DrasiLib derives (4.5).
// INVARIANT: constant replay settings
#[allow(clippy::expect_used)]
fn settings_schema() -> crate::graph::ConfigurationSchema {
    use crate::graph::{ConfigurationField, ConfigurationType};
    use drasi_contracts::definition::{DerivedSetting, DERIVED_KEYWORD};
    crate::graph::ConfigurationSchema {
        fields: std::collections::BTreeMap::from([
            (
                Arc::from("inputs"),
                ConfigurationField::described(
                    ConfigurationType::Array,
                    true,
                    "The replay's one input: the producer whose results it replays, and its port.",
                    serde_json::json!({
                        DERIVED_KEYWORD: DerivedSetting::Inputs.as_str(),
                        "items": {
                            "type": "object",
                            "required": ["component"],
                            "properties": {
                                "component": {"type": "string", "format": "uuid"},
                                "port": {"type": ["string", "null"]},
                            },
                            "additionalProperties": false,
                        },
                    }),
                )
                .expect("constant replay settings"),
            ),
            (
                Arc::from("stream"),
                ConfigurationField::described(
                    ConfigurationType::String,
                    true,
                    "The stream of the `out` port.",
                    serde_json::json!({DERIVED_KEYWORD: DerivedSetting::Stream.as_str()}),
                )
                .expect("constant replay settings"),
            ),
            (
                Arc::from("recovery"),
                ConfigurationField::described(
                    ConfigurationType::String,
                    false,
                    "What to do when output the reaction has not handled is no longer kept: strict (default) fails, autoReset sends the current results as a replacement for the whole view, autoSkipGap tells the reaction that a gap was skipped and carries on from what is kept.",
                    serde_json::json!({"enum": ["strict", "autoReset", "autoSkipGap"]}),
                )
                .expect("constant replay settings"),
            ),
        ]),
        allow_additional: false,
    }
}

impl Default for QueryReplayFactory {
    // INVARIANT: a constant implementation identity is valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: crate::graph::FactoryDescriptor {
                implementation: crate::graph::ImplementationIdentity::try_new(
                    LIB_QUERY_REPLAY,
                    "1",
                )
                .expect("implementation"),
                role: crate::graph::ComponentRole::Transformer,
                configuration_version: 1,
                configuration: settings_schema(),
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
                            crate::graph::ResourceRole::IndexBackend,
                        ),
                    ),
                ]),
            },
        }
    }
}

/// The replay's one query change input and output.
fn replay_descriptor(id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        id,
        vec![
            PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::new(
                PortId::try_new("out")?,
                PortDirection::Output,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            ),
        ],
    )?)
}

/// The producer a replay replays: the component of its one input.
fn replayed(inputs: &serde_json::Value) -> anyhow::Result<crate::ComponentId> {
    match inputs.as_array().map(Vec::as_slice) {
        Some([input]) => Ok(crate::ComponentId::try_new(
            input
                .get("component")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    anyhow::anyhow!("configuration field inputs[0] names no component")
                })?,
        )?),
        _ => anyhow::bail!("configuration field inputs: a query replay reads exactly one input"),
    }
}

fn policy(recovery: Option<&str>) -> anyhow::Result<ConsumerRecoveryPolicy> {
    Ok(match recovery.unwrap_or("strict") {
        "strict" => ConsumerRecoveryPolicy::Strict,
        "autoReset" => ConsumerRecoveryPolicy::AutoReset,
        "autoSkipGap" => ConsumerRecoveryPolicy::AutoSkipGap,
        _ => anyhow::bail!("unknown consumer recovery policy"),
    })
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
    fn record_schemas(&self) -> Vec<Arc<crate::graph::Schema>> {
        vec![QueryChangeCodec::schema()]
    }
    fn record_namespace(
        &self,
        _specification: &crate::graph::ComponentSpecification,
        _port: &crate::graph::PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        Some(drasi_contracts::definition::RecordNamespace::FromInput)
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: crate::graph::ConfigurationValue,
    ) -> anyhow::Result<crate::graph::ComponentSpecification> {
        let configuration =
            crate::graph::configuration_settings(&self.descriptor.configuration, configuration)?;
        crate::graph::literal_setting(&configuration, "inputs", "the replayed producer")?;
        Ok(crate::graph::ComponentSpecification {
            descriptor: replay_descriptor(id)?,
            role: crate::graph::ComponentRole::Transformer,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: std::collections::BTreeMap::new(),
        })
    }
    fn validate(&self, spec: &crate::graph::ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            spec.descriptor == replay_descriptor(spec.descriptor.id().clone())?,
            "query replay requires one query change input and one output"
        );
        if let Some(crate::graph::ConfigurationValue::Literal(value)) =
            spec.configuration.get("inputs")
        {
            replayed(value)?;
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
            policy(Some(value.as_str().ok_or_else(|| {
                anyhow::anyhow!("unknown consumer recovery policy")
            })?))?;
        }
        Ok(())
    }
    async fn create(
        &self,
        context: crate::graph::ConstructionContext,
    ) -> Result<crate::graph::ConstructedComponent, crate::graph::ComponentCreationError> {
        fn terminal(error: impl Into<anyhow::Error>) -> crate::graph::ComponentCreationError {
            crate::graph::ComponentCreationError::terminal(error)
        }
        let results = context
            .resources::<QueryResultsResource>("results")
            .map_err(terminal)?
            .pop()
            .ok_or_else(|| terminal(anyhow::anyhow!("missing query results")))?;
        let progress = context
            .resources::<DeliveryProgressResource>("progress")
            .map_err(terminal)?
            .pop()
            .ok_or_else(|| terminal(anyhow::anyhow!("missing consumer progress")))?;
        let config = context.configuration();
        let query = replayed(
            config
                .get("inputs")
                .ok_or_else(|| terminal(anyhow::anyhow!("missing configuration field inputs")))?,
        )
        .map_err(terminal)?;
        let stream = config
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| terminal(anyhow::anyhow!("missing stream")))?;
        let policy =
            policy(config.get("recovery").and_then(serde_json::Value::as_str)).map_err(terminal)?;
        let instance = QueryReplayTransformer::with_reader(
            context.component_id.clone(),
            query,
            StreamId::try_new(stream).map_err(terminal)?,
            results.0.clone(),
            progress.0.clone(),
            policy,
        );
        Ok(crate::graph::ConstructedComponent::transformer(Box::new(
            instance,
        )))
    }
}
