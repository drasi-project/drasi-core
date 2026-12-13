// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The recorders: `drasi.test/recorder`, a reaction that completes each input
//! once it has recorded it (`handled`), and `drasi.test/delivery-recorder`,
//! a reaction whose deliveries the host's delivery runner tracks (it needs
//! `delivery`). Both record every change they receive, in order, with its
//! before and after image, the envelope's stream and sequence and, for the
//! delivery recorder, the delivery ID ([`crate::control::recording`], by
//! component ID). With `journal`, each record is also appended to that file
//! before the input completes, so a test can read what a process that
//! crashed received.
//!
//! `note` applies in place, `journal` at a restart, `onPermanentFailure`
//! recreates the recorder.

use std::{io::Write, sync::Arc};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    Capability, ChangeClass, ChangeEnvelope, Claim, ComponentDescriptor, ConfigurationRefusal,
    DeliveryGuarantee, DeliveryHandler, DeliveryItem, GraphChangeCodec, InputEnvelope,
    InstanceDeclaration, KindCapabilities, PermanentFailurePolicy, ReactionCompletion,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, ApplyError, Assessment, LifecycleResult, PauseContext, ResumeContext,
    StartContext, StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::update_planning::{self, BoundaryPlanner, InstanceBoundary};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    wire::{ApplyUpdateRequest, CreateRequest, DeclareRequest, UpdateRequest},
    Capabilities, Component, ControlSender, CreatedComponent, DeliveryReactionMode, Factory,
    FactoryMetadata, HostServices, PluginComponent, PluginManagement, PluginReaction,
    ServiceBindings, UpdatePlanner,
};
use serde::{Deserialize, Serialize};

use crate::control::{self, Operation, Received, Recording};

/// The recorder's factory kind.
pub const TEST_RECORDER: &str = "drasi.test/recorder";
/// The delivery recorder's factory kind.
pub const TEST_DELIVERY_RECORDER: &str = "drasi.test/delivery-recorder";

pub(crate) fn definition() -> Schema {
    use ValueType::*;
    Schema::new([
        Field::new("note", String, false, "Free text with no effect. A change applies in place.").default("").change(ChangeClass::Live),
        Field::new("journal", String, false, "A file each record is also appended to, as one JSON line, before the input completes. A change restarts the recorder.").change(ChangeClass::Runtime),
        Field::on_permanent_failure(),
    ])
}

/// The recorders' configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecorderConfig {
    /// Free text.
    #[serde(default)]
    pub note: String,
    /// The file records are appended to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal: Option<String>,
    /// What the graph does with an input that can never be recorded.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
}

impl RecorderConfig {
    fn parse(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(
            config
                .journal
                .as_ref()
                .is_none_or(|journal| !journal.is_empty()),
            "journal",
            "journal must not be empty",
        )?;
        Ok(config)
    }
}

fn assess(request: &UpdateRequest) -> Result<Assessment> {
    let (current, proposed) = update_planning::configurations(request, RecorderConfig::parse)?;
    let mut planner = BoundaryPlanner::default();
    planner.field("note", current.note != proposed.note, UpdateBoundary::Pause);
    planner.field(
        "journal",
        current.journal != proposed.journal,
        UpdateBoundary::Stop,
    );
    planner.field(
        "onPermanentFailure",
        current.on_permanent_failure != proposed.on_permanent_failure,
        UpdateBoundary::Replace,
    );
    Ok(planner.assessment())
}

/// Reads the records a journal file holds.
///
/// # Errors
///
/// When the file cannot be read or a line is not a record.
pub fn read_journal(path: &std::path::Path) -> Result<Vec<Received>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

/// What both recorders share.
struct Recorder {
    descriptor: ComponentDescriptor,
    config: RecorderConfig,
    recording: Arc<Recording>,
    object: u64,
    running: bool,
    paused: bool,
}

impl Recorder {
    fn new(descriptor: ComponentDescriptor, config: RecorderConfig) -> Result<Self> {
        let recording = control::recording(descriptor.id().as_str())?;
        let object = recording.object()?;
        Ok(Self {
            descriptor,
            config,
            recording,
            object,
            running: false,
            paused: false,
        })
    }

    fn start(&mut self) -> Result<()> {
        anyhow::ensure!(!self.running, "the recorder already started");
        if let Some(journal) = &self.config.journal {
            self.recording
                .restore(read_journal(std::path::Path::new(journal))?)?;
        }
        self.running = true;
        self.paused = false;
        Ok(())
    }

    /// Records the changes of `envelope` (only the one at `only`, when
    /// given).
    fn record(
        &self,
        envelope: &ChangeEnvelope,
        only: Option<usize>,
        delivery: Option<String>,
    ) -> Result<()> {
        anyhow::ensure!(self.running, "the recorder is not running");
        let changes = GraphChangeCodec::decode_changes(envelope)?;
        let count = changes.len();
        let stream = envelope.system().stream().to_string();
        let sequence = envelope.system().sequence();
        for (index, change) in changes.into_iter().enumerate() {
            if only.is_some_and(|only| only != index) {
                continue;
            }
            // A patch (`Update`) keeps the properties it neither sets nor removes.
            let (operation, metadata, properties, patch) = match change {
                SourceChange::Insert { element } => (
                    Operation::Insert,
                    element.metadata().clone(),
                    Some(serde_json::Map::from(element.properties())),
                    None,
                ),
                SourceChange::Replace { element } => (
                    Operation::Update,
                    element.metadata().clone(),
                    Some(serde_json::Map::from(element.properties())),
                    None,
                ),
                SourceChange::Update {
                    element,
                    removed_properties,
                } => (
                    Operation::Update,
                    element.metadata().clone(),
                    Some(serde_json::Map::from(element.properties())),
                    Some(removed_properties),
                ),
                SourceChange::Delete { metadata } => (Operation::Delete, metadata, None, None),
                SourceChange::Future { .. } => {
                    anyhow::bail!("the recorder does not take scheduled re-evaluations")
                }
            };
            let namespace = metadata.reference.namespace.to_string();
            let element = metadata.reference.element_id.to_string();
            let before = self.recording.current(&namespace, &element)?;
            let after = properties.map(|properties| {
                let mut after = match &patch {
                    Some(removed) => {
                        let mut kept = before.clone().unwrap_or_default();
                        kept.retain(|name, _| !removed.contains(name));
                        kept
                    }
                    None => std::collections::BTreeMap::new(),
                };
                after.extend(properties);
                after
            });
            let received = Received {
                operation,
                namespace,
                element,
                labels: metadata.labels.iter().map(ToString::to_string).collect(),
                before,
                after,
                stream: stream.clone(),
                sequence,
                change: (index, count),
                delivery: delivery.clone(),
                object: self.object,
            };
            if let Some(journal) = &self.config.journal {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(journal)
                    .with_context(|| format!("opening the journal {journal}"))?;
                let mut line = serde_json::to_vec(&received)?;
                line.push(b'\n');
                file.write_all(&line)?;
                file.sync_data()?;
            }
            self.recording.push(received)?;
        }
        Ok(())
    }

    fn apply(&mut self, ctx: &ApplyContext, update: &ApplyUpdateRequest) -> Result<(), ApplyError> {
        let current = RecorderConfig::parse(&update.request.current.configuration)
            .map_err(ApplyError::refused)?;
        let proposed = RecorderConfig::parse(&update.request.proposed.configuration)
            .map_err(ApplyError::refused)?;
        update_planning::confirm_update(update, "recorder", current == self.config, || {
            assess(&update.request).map_err(ApplyError::refused)
        })?;
        update_planning::ensure_plan_boundary(&update.plan, ctx.boundary())?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "recorder",
            self.running,
            self.paused,
        )? {
            InstanceBoundary::Pause | InstanceBoundary::Stop => self.config = proposed,
        }
        Ok(())
    }
}

#[async_trait]
impl PluginComponent for HandledRecorder {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.0.config)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, dispose);
    async fn start(&mut self, _ctx: &mut StartContext) -> LifecycleResult {
        Ok(self.0.start()?)
    }
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.0.paused = true;
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.0.paused = false;
        Ok(())
    }
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.0.running = false;
        self.0.paused = false;
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for HandledRecorder {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        self.0.apply(ctx, update)
    }
}

#[async_trait]
impl PluginComponent for DeliveryRecorder {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.0.config)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, dispose);
    async fn start(&mut self, _ctx: &mut StartContext) -> LifecycleResult {
        Ok(self.0.start()?)
    }
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.0.paused = true;
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.0.paused = false;
        Ok(())
    }
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.0.running = false;
        self.0.paused = false;
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for DeliveryRecorder {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        self.0.apply(ctx, update)
    }
}

/// Records each input and then completes it.
struct HandledRecorder(Recorder);

#[async_trait]
impl PluginReaction for HandledRecorder {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        anyhow::ensure!(input.port.as_str() == "in", "unknown recorder input port");
        self.0.record(&input.envelope, None, None)
    }
}

/// Records each delivered operation with its delivery ID.
struct DeliveryRecorder(Recorder);

#[async_trait]
impl DeliveryHandler for DeliveryRecorder {
    async fn handle(&mut self, item: DeliveryItem<'_>) -> Result<()> {
        anyhow::ensure!(item.port.as_str() == "in", "unknown recorder input port");
        self.0.record(
            item.envelope,
            Some(item.position.operation()),
            Some(item.id.to_string()),
        )
    }
}

/// Creates [`TEST_RECORDER`] reactions.
pub struct RecorderReactionFactory;

impl Factory for RecorderReactionFactory {
    /// Inputs are not keyed on producer identity.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config = RecorderConfig::parse(&request.request.configuration)?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }

    fn configuration(&self) -> Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(TEST_RECORDER, &definition(), ReactionCompletion::Handled)
            .with_capabilities(capabilities(HostServices::default()))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        Ok(Component::Reaction(Box::new(HandledRecorder(Recorder::new(
            self.metadata().descriptor(request.id.clone())?,
            RecorderConfig::parse(&request.configuration)?,
        )?)))
        .into())
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
}

impl UpdatePlanner for RecorderReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
}

/// Creates [`TEST_DELIVERY_RECORDER`] reactions.
pub struct DeliveryRecorderReactionFactory;

impl Factory for DeliveryRecorderReactionFactory {
    /// Exactly-once inputs keyed on durable producer identity.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config = RecorderConfig::parse(&request.request.configuration)?;
        Ok(request.delivery_reaction(DeliveryGuarantee::ExactlyOnce, config.on_permanent_failure))
    }

    fn configuration(&self) -> Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            TEST_DELIVERY_RECORDER,
            &definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(capabilities(HostServices {
            delivery_reaction: Some(DeliveryReactionMode::External),
            ..HostServices::default()
        }))
        // It delivers exactly once; its delivery progress is the `delivery`
        // slot's, not its own state.
        .with_kind_capabilities(
            KindCapabilities::new()
                .with_requires(Claim::any_input(Capability::ExactlyOnceDelivery)),
        )
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        Ok(
            Component::DeliveryReaction(Box::new(DeliveryRecorder(Recorder::new(
                self.metadata().descriptor(request.id.clone())?,
                RecorderConfig::parse(&request.configuration)?,
            )?)))
            .into(),
        )
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
}

impl UpdatePlanner for DeliveryRecorderReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
}

fn capabilities(services: HostServices) -> Capabilities {
    use drasi_plugin_sdk::contracts::ComponentUpdateMode::*;
    Capabilities {
        management: true,
        update_modes: vec![InPlace, Restart, Recreate],
        erases_owned_state: true,
        services,
        ..Capabilities::default()
    }
}
