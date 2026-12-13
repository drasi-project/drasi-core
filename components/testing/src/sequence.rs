// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The sequence source (`drasi.test/sequence`) and its bootstrap provider
//! (`drasi.test/sequence-bootstrap`).
//!
//! The source emits the steps of its script ([`crate::script`]) one at a
//! time, only when a test asks for them ([`crate::control::SourceControl`]),
//! so its output never depends on a clock. Each step is one envelope. The
//! source keeps its position and rows in its component state: a restarted
//! or recreated source resumes after its last step; when that state does not
//! survive (a memory store), it resumes at the position it last published,
//! as a live reader resumes at its external system's head. With
//! `admission`, each step is admitted to the source's journal under the
//! source's own producer, with the position as the producer sequence and the
//! state committed in the same transaction, so a crash neither loses nor
//! repeats a step; readers start from the journal. Without `admission` the
//! host pulls each step, and a reader's starting state comes from the
//! bootstrap provider, which serves the rows of the source's last emitted
//! step.

use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::definition::{DerivedSetting, RecordNamespace};
use drasi_plugin_sdk::contracts::{
    BootstrapSnapshot, Capability, ChangeClass, ChangeEnvelope, Claim, ComponentDescriptor,
    ComponentId, ComponentUpdateMode, ConfigurationRefusal, GraphChangeCodec, InstanceDeclaration,
    OutputEnvelope, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{
    ActivationScope, ApplyContext, ApplyError, Assessment, CancellationToken, DisposeContext,
    LifecycleError, LifecycleResult, PauseContext, PauseGate, ResumeContext, StartContext,
    StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::update_planning::{self, BoundaryPlanner, InstanceBoundary};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    wire::{ApplyUpdateRequest, CreateRequest, DeclareRequest, UpdateRequest},
    AdmissionErrorKind, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, Capabilities, Component, ComponentStateService,
    ControlSender, CreatedComponent, ElementNamespace, Factory, FactoryMetadata, HostAdmission,
    HostServices, HostSourceProgress, PluginBootstrapProvider, PluginComponent, PluginManagement,
    PluginSource, QuiescentBootstrapProvider, ServedSource, ServiceBindings, StateMutation,
    UpdatePlanner,
};
use serde::{Deserialize, Serialize};

use crate::control::{self, SourceControl};
use crate::script::{self, Row, Rows, ScriptSettings, Step};

/// The source's factory kind.
pub const TEST_SEQUENCE: &str = "drasi.test/sequence";
/// The bootstrap provider's factory kind.
pub const TEST_SEQUENCE_BOOTSTRAP: &str = "drasi.test/sequence-bootstrap";

const POSITION: &str = "position";
const ROW: &str = "row/";

pub(crate) fn definition() -> Schema {
    use ValueType::*;
    Schema::new([
        Field::new("stream", String, true, "The output stream.").derived(DerivedSetting::Stream),
        Field::new(
            "seed",
            Integer,
            true,
            "Selects the scripted sequence. A change applies in place to the steps after it.",
        )
        .minimum(0)
        .maximum(u64::MAX)
        .change(ChangeClass::Live),
        Field::new(
            "keys",
            Integer,
            true,
            "How many rows the script touches, k0 to k<keys-1>. A change restarts the source.",
        )
        .minimum(1)
        .maximum(u64::from(u32::MAX))
        .change(ChangeClass::Runtime),
        Field::new(
            "groups",
            Integer,
            true,
            "How many groups the rows fall into, g0 to g<groups-1>. A change restarts the source.",
        )
        .minimum(1)
        .maximum(u64::from(u32::MAX))
        .change(ChangeClass::Runtime),
        Field::new(
            "label",
            String,
            true,
            "The label of every row. A change applies in place to the steps after it.",
        )
        .change(ChangeClass::Live),
    ])
}

/// The source's configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SequenceSourceConfig {
    /// The output stream.
    pub stream: StreamId,
    /// Selects the scripted sequence.
    pub seed: u64,
    /// How many rows the script touches.
    pub keys: u32,
    /// How many groups the rows fall into.
    pub groups: u32,
    /// The label of every row.
    pub label: String,
}

impl SequenceSourceConfig {
    fn parse(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(config.keys > 0, "keys", "keys must be positive")?;
        ConfigurationRefusal::ensure(config.groups > 0, "groups", "groups must be positive")?;
        ConfigurationRefusal::ensure(!config.label.is_empty(), "label", "label must not be empty")?;
        ConfigurationRefusal::ensure(
            config.groups <= config.keys,
            "groups",
            format!(
                "groups ({}) cannot exceed keys ({}): a group would hold no row",
                config.groups, config.keys
            ),
        )?;
        Ok(config)
    }

    /// The settings that decide the steps.
    pub fn script(&self) -> ScriptSettings {
        ScriptSettings {
            seed: self.seed,
            keys: self.keys,
            groups: self.groups,
        }
    }
}

/// `seed` and `label` apply in place; `keys` and `groups` at a restart.
fn assess(request: &UpdateRequest) -> Result<Assessment> {
    let (current, proposed) =
        update_planning::configurations(request, SequenceSourceConfig::parse)?;
    anyhow::ensure!(
        current.stream == proposed.stream,
        "the sequence source's stream cannot change"
    );
    let mut planner = BoundaryPlanner::default();
    planner.field("seed", current.seed != proposed.seed, UpdateBoundary::Pause);
    planner.field(
        "label",
        current.label != proposed.label,
        UpdateBoundary::Pause,
    );
    planner.field("keys", current.keys != proposed.keys, UpdateBoundary::Stop);
    planner.field(
        "groups",
        current.groups != proposed.groups,
        UpdateBoundary::Stop,
    );
    Ok(planner.assessment())
}

/// The element of row `key`, in `namespace`.
pub fn element(namespace: &str, label: &str, key: u32, row: &Row, position: u64) -> Element {
    let mut properties = ElementPropertyMap::new();
    properties.insert(
        "key",
        ElementValue::String(Arc::from(script::element_id(key).as_str())),
    );
    properties.insert("group", ElementValue::String(Arc::from(row.group.as_str())));
    properties.insert("value", ElementValue::Integer(row.value));
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(namespace, &script::element_id(key)),
            labels: Arc::from([Arc::from(label)]),
            effective_from: position,
        },
        properties,
    }
}

fn change(namespace: &str, label: &str, step: &Step, position: u64) -> SourceChange {
    match step {
        Step::Insert { key, row } => SourceChange::Insert {
            element: element(namespace, label, *key, row, position),
        },
        Step::Update { key, row } => SourceChange::Replace {
            element: element(namespace, label, *key, row, position),
        },
        Step::Delete { key } => SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new(namespace, &script::element_id(*key)),
                labels: Arc::from([Arc::from(label)]),
                effective_from: position,
            },
        },
    }
}

fn mutations(position: u64, step: &Step) -> Result<Vec<StateMutation>> {
    let row = format!("{ROW}{}", step.key());
    Ok(vec![
        StateMutation::Put {
            key: POSITION.into(),
            value: serde_json::to_vec(&position)?,
        },
        match step {
            Step::Insert { row: value, .. } | Step::Update { row: value, .. } => {
                StateMutation::Put {
                    key: row,
                    value: serde_json::to_vec(value)?,
                }
            }
            Step::Delete { .. } => StateMutation::Remove { key: row },
        },
    ])
}

async fn restore(state: &ComponentStateService) -> Result<(u64, Rows)> {
    let position = match state.get(POSITION).await? {
        Some(bytes) => serde_json::from_slice(&bytes)?,
        None => 0,
    };
    let mut rows = Rows::new();
    for key in state.keys().await? {
        if let Some(row) = key.strip_prefix(ROW) {
            let bytes = state
                .get(&key)
                .await?
                .with_context(|| format!("state key {key} vanished"))?;
            rows.insert(row.parse()?, serde_json::from_slice(&bytes)?);
        }
    }
    Ok((position, rows))
}

/// The emitted position and rows, and the configuration the next step uses.
struct Progress {
    config: SequenceSourceConfig,
    position: u64,
    rows: Rows,
    /// The transport sequence of the last pulled envelope.
    sequence: u64,
}

impl Progress {
    /// The next step, its envelope (numbered `sequence`) and its state
    /// mutations.
    fn next(
        &self,
        namespace: &str,
        sequence: u64,
    ) -> Result<(Step, ChangeEnvelope, Vec<StateMutation>)> {
        let position = self.position + 1;
        let step = script::step(&self.config.script(), position, &self.rows);
        let envelope = GraphChangeCodec::encode_change(
            change(namespace, &self.config.label, &step, position),
            self.config.stream.clone(),
            sequence,
            None,
        )?;
        let mutations = mutations(position, &step)?;
        Ok((step, envelope, mutations))
    }

    fn advance(&mut self, step: &Step) {
        self.position += 1;
        script::apply(&mut self.rows, step);
    }
}

/// A source whose host pulls its steps, or whose worker admits them.
pub struct SequenceSource {
    descriptor: ComponentDescriptor,
    namespace: String,
    control: Arc<SourceControl>,
    progress: Arc<tokio::sync::Mutex<Progress>>,
    state: Option<ComponentStateService>,
    admission: Option<HostAdmission>,
    /// A pulled step whose state commit has not been confirmed.
    pending: Option<(Step, OutputEnvelope, Vec<StateMutation>)>,
    scope: Option<ActivationScope>,
    running: bool,
    paused: bool,
}

impl SequenceSource {
    fn new(
        descriptor: ComponentDescriptor,
        config: SequenceSourceConfig,
        services: ServiceBindings,
    ) -> Result<Self> {
        let namespace = descriptor.id().to_string();
        Ok(Self {
            control: control::source(&namespace)?,
            namespace,
            descriptor,
            progress: Arc::new(tokio::sync::Mutex::new(Progress {
                config,
                position: 0,
                rows: Rows::new(),
                sequence: 0,
            })),
            state: services.state,
            admission: services.admission,
            pending: None,
            scope: None,
            running: false,
            paused: false,
        })
    }

    async fn start_activation(&mut self, floor: u64) -> Result<()> {
        anyhow::ensure!(!self.running, "the sequence source already started");
        let mut restored = match &self.state {
            Some(state) => restore(state).await?,
            None => (0, Rows::new()),
        };
        // Pulled steps are a live tail: a source whose state did not survive
        // (a memory store) resumes at the head it last published, as a
        // reader of an external system resumes at that system's head.
        if self.admission.is_none() && restored.0 == 0 {
            let published = self.control.published();
            restored = (published.position, published.rows);
        }
        {
            let mut progress = self.progress.lock().await;
            if restored.0 >= progress.position {
                (progress.position, progress.rows) = restored;
            }
            progress.sequence = progress.sequence.max(floor);
        }
        let (position, rows, label) = {
            let progress = self.progress.lock().await;
            (
                progress.position,
                progress.rows.clone(),
                progress.config.label.clone(),
            )
        };
        if let Some(admission) = &self.admission {
            let producer = self.descriptor.id().clone();
            let session = admission
                .register_producer(&producer)
                .await
                .map_err(anyhow::Error::from)?;
            let status = admission
                .producer_status(&session)
                .await
                .map_err(anyhow::Error::from)?;
            let next = status
                .next_sequence
                .context("the source's producer sequence is exhausted")?;
            anyhow::ensure!(
                next == position + 1,
                "the source's journal holds {} steps but its state is at step {position}",
                next - 1
            );
            let mut scope = ActivationScope::new();
            scope.spawn(admit(
                Admitter {
                    admission: admission.clone(),
                    session,
                    namespace: self.namespace.clone(),
                    control: self.control.clone(),
                    progress: self.progress.clone(),
                },
                scope.gate(),
                scope.token(),
            ));
            self.scope = Some(scope);
        }
        self.control.publish(position, &rows, &label);
        self.running = true;
        self.paused = false;
        Ok(())
    }
}

struct Admitter {
    admission: HostAdmission,
    session: drasi_plugin_sdk::contracts::ProducerSession,
    namespace: String,
    control: Arc<SourceControl>,
    progress: Arc<tokio::sync::Mutex<Progress>>,
}

/// Admits each requested step with the state it leaves. A step is retried
/// until the journal accepts it; one whose outcome is unknown is resolved
/// from the producer's committed head.
async fn admit(admitter: Admitter, mut gate: PauseGate, token: CancellationToken) -> Result<()> {
    loop {
        if !gate.wait_running().await {
            return Ok(());
        }
        let position = admitter.progress.lock().await.position;
        tokio::select! {
            _ = token.cancelled() => return Ok(()),
            _ = gate.pause_requested() => continue,
            _ = admitter.control.requested_after(position) => {}
        }
        if !gate.wait_running().await {
            return Ok(());
        }
        let mut progress = admitter.progress.lock().await;
        let sequence = progress.position + 1;
        let (step, envelope, mutations) = progress.next(&admitter.namespace, sequence)?;
        let admitted = loop {
            match admitter
                .admission
                .admit_wait_with_state(&admitter.session, sequence, &envelope, mutations.clone())
                .await
            {
                Ok(_) => break true,
                Err(error) => match error.kind {
                    AdmissionErrorKind::Busy | AdmissionErrorKind::CapacityExhausted => {}
                    // The host opens a source's mailbox when it starts
                    // processing, after Start returns, and closes it at a
                    // pause: the step waits for it, through the pause gate.
                    // Stop cancels the token.
                    AdmissionErrorKind::Closed if !token.is_cancelled() => break false,
                    AdmissionErrorKind::Closed => return Ok(()),
                    AdmissionErrorKind::AcceptanceUnknown | AdmissionErrorKind::Sequence => {
                        let status = admitter
                            .admission
                            .producer_status(&admitter.session)
                            .await
                            .map_err(anyhow::Error::from)?;
                        if status.next_sequence.is_some_and(|next| next > sequence) {
                            break true;
                        }
                    }
                    _ => return Err(anyhow::Error::from(error).context("admitting a step")),
                },
            }
            if token.is_cancelled() {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        if !admitted {
            drop(progress);
            tokio::select! {
                _ = token.cancelled() => return Ok(()),
                _ = gate.pause_requested() => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
            continue;
        }
        progress.advance(&step);
        admitter
            .control
            .publish(progress.position, &progress.rows, &progress.config.label);
    }
}

#[async_trait]
impl PluginComponent for SequenceSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        let progress = self
            .progress
            .try_lock()
            .context("the sequence source is busy")?;
        Ok(serde_json::to_value(&progress.config)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        let floor = ctx
            .output_sequence_floors()
            .get(&PortId::output())
            .copied()
            .unwrap_or(0);
        Ok(self.start_activation(floor).await?)
    }
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        if let Some(scope) = &self.scope {
            scope.pause(ctx).await?;
        }
        self.paused = true;
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        if let Some(scope) = &self.scope {
            scope.resume();
        }
        self.paused = false;
        Ok(())
    }
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        if let Some(scope) = &mut self.scope {
            scope.stop(ctx).await?;
        }
        self.scope = None;
        self.running = false;
        self.paused = false;
        Ok(())
    }
    /// The host erases the component state; the source owns nothing else.
    async fn dispose(&mut self, _ctx: &DisposeContext) -> LifecycleResult {
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for SequenceSource {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let current = SequenceSourceConfig::parse(&update.request.current.configuration)
            .map_err(ApplyError::refused)?;
        let proposed = SequenceSourceConfig::parse(&update.request.proposed.configuration)
            .map_err(ApplyError::refused)?;
        let mut progress = self.progress.lock().await;
        update_planning::confirm_update(
            update,
            "sequence source",
            current == progress.config,
            || assess(&update.request).map_err(ApplyError::refused),
        )?;
        update_planning::ensure_plan_boundary(&update.plan, ctx.boundary())?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "sequence source",
            self.running,
            self.paused,
        )? {
            InstanceBoundary::Pause | InstanceBoundary::Stop => progress.config = proposed,
        }
        Ok(())
    }
}

#[async_trait]
impl PluginSource for SequenceSource {
    /// Emits the next requested step. Waiting is cancel-safe; a step whose
    /// state commit was interrupted is committed again and returned by the
    /// next call.
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        anyhow::ensure!(self.running, "the sequence source is not running");
        anyhow::ensure!(
            self.admission.is_none(),
            "a sequence source with admission is driven by its journal, not pulled"
        );
        if self.pending.is_none() {
            let position = self.progress.lock().await.position;
            self.control.requested_after(position).await;
            let progress = self.progress.lock().await;
            let (step, envelope, mutations) =
                progress.next(&self.namespace, progress.sequence + 1)?;
            self.pending = Some((
                step,
                OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope,
                },
                mutations,
            ));
        }
        if let (Some(state), Some((_, _, mutations))) = (&self.state, &self.pending) {
            state.commit(mutations.clone()).await?;
        }
        let (step, output, _) = self.pending.take().context("no pending step")?;
        let mut progress = self.progress.lock().await;
        progress.advance(&step);
        progress.sequence += 1;
        self.control
            .publish(progress.position, &progress.rows, &progress.config.label);
        Ok(Some(output))
    }
}

/// Creates [`TEST_SEQUENCE`] sources.
pub struct SequenceSourceFactory;

impl Factory for SequenceSourceFactory {
    /// Outputs admitted to a journal carry its identity (durable, with
    /// `replay` and `persistence`, on a persistent journal, which also keeps
    /// the source's state). Pulled outputs are volatile, and a pulled source
    /// whose state is on a store with `persistence` keeps its position and
    /// rows across a restart, so it provides `persistence`.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        SequenceSourceConfig::parse(&request.request.configuration)?;
        let pulled = request.volatile_outputs();
        let pulled = match request.bound_persistence("state") {
            Some(true) => pulled.providing(Claim::component(Capability::Persistence)),
            _ => pulled,
        };
        Ok(request.source_declaration(pulled))
    }

    fn configuration(&self) -> Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(TEST_SEQUENCE, &definition())
            .with_capabilities(Capabilities {
                management: true,
                // Recreate: a `replace` directive builds the source again.
                update_modes: vec![
                    ComponentUpdateMode::InPlace,
                    ComponentUpdateMode::Restart,
                    ComponentUpdateMode::Recreate,
                ],
                erases_owned_state: true,
                services: HostServices {
                    source_admission: true,
                    component_state: true,
                    ..HostServices::default()
                },
                ..Capabilities::default()
            })
            .with_record_namespace(RecordNamespace::ComponentId)
            // Volatile outputs, or through admission its journal's identity.
            .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::volatile_source())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let config = SequenceSourceConfig::parse(&request.configuration)?;
        Ok(Component::Source(Box::new(SequenceSource::new(
            self.metadata().descriptor(request.id.clone())?,
            config,
            services,
        )?))
        .into())
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
}

impl UpdatePlanner for SequenceSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
}

/// Creates [`TEST_SEQUENCE_BOOTSTRAP`] providers.
pub struct SequenceBootstrapFactory;

impl BootstrapFactory for SequenceBootstrapFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata::new(TEST_SEQUENCE_BOOTSTRAP, &Schema::new([]))
    }

    /// A quiescent provider in the namespace of the source it serves.
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> Result<PluginBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "the sequence bootstrap keeps no source boundary"
        );
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(
            SequenceBootstrapProvider {
                served: session.served()?.clone(),
            },
        )))
    }
}

/// Serves the rows of the served source's last emitted step.
struct SequenceBootstrapProvider {
    served: ServedSource,
}

#[async_trait]
impl QuiescentBootstrapProvider for SequenceBootstrapProvider {
    fn validate_subscriber_scope(
        &self,
        _instance_id: &str,
        _graph_id: &str,
        _component_id: &ComponentId,
    ) -> Result<()> {
        Ok(())
    }

    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        let namespace = self.served.source.to_string();
        let control = control::source(&namespace)?;
        let published = control.published();
        control.serve();
        let envelopes = published
            .rows
            .iter()
            .zip(1u64..)
            .map(|((key, row), sequence)| {
                GraphChangeCodec::encode_change(
                    SourceChange::Insert {
                        element: element(
                            &namespace,
                            &published.label,
                            *key,
                            row,
                            published.position,
                        ),
                    },
                    self.served.stream.clone(),
                    sequence,
                    None,
                )
                .map_err(anyhow::Error::from)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(envelopes.into_iter().map(Ok))),
            watermarks: Vec::new(),
        })
    }

    /// The snapshot owns no workers.
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
}
