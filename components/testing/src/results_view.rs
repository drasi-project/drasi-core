// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The results view: `drasi.test/results-view`, a reaction that holds the
//! current results of each of its inputs, so a test can read them and
//! subscribe to their later changes ([`crate::control::results_view`], by
//! component ID).
//!
//! It declares its input a snapshot input (`Capabilities::snapshot_inputs`):
//! at each start the host hands it every connected producer's current
//! contents as its starting state, and then the changes after them. The
//! view keeps each input's results (by stream) keyed by element namespace
//! and ID: a snapshot replaces what it holds for that stream, an insert or
//! a replace sets the element, a patch updates it and a delete removes it.
//! An input that is no longer bound is dropped.
//!
//! With `journal`, each event is also appended to that file as one JSON line
//! ([`JournalLine`], read back with [`read_journal`]) before the view applies
//! it, so a test can read a view that runs in another process.
//!
//! `note` applies in place, `journal` at a restart; `onPermanentFailure`
//! recreates the view.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use std::io::Write;

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ChangeClass, ChangeEnvelope, ComponentDescriptor, ConfigurationRefusal, GraphChangeCodec,
    InputBinding, InputEnvelope, InstanceDeclaration, PermanentFailurePolicy, PortId,
    ReactionCompletion, SnapshotConsumer,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, ApplyError, Assessment, LifecycleResult, PauseContext, ResumeContext,
    StartContext, StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::types::models::{ElementMetadata, SourceChange};
use drasi_plugin_sdk::update_planning::{self, BoundaryPlanner, InstanceBoundary};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    wire::{ApplyUpdateRequest, CreateRequest, DeclareRequest, UpdateRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginComponent, PluginInputBindings, PluginManagement, PluginReaction, ServiceBindings,
    UpdatePlanner,
};
use serde::{Deserialize, Serialize};

use crate::control::{self, Image, ResultsView, ViewEvent};

/// The results view's factory kind.
pub const TEST_RESULTS_VIEW: &str = "drasi.test/results-view";

fn definition() -> Schema {
    use ValueType::*;
    Schema::new([
        Field::new(
            "note",
            String,
            false,
            "Free text with no effect. A change applies in place.",
        )
        .default("")
        .change(ChangeClass::Live),
        Field::new(
            "journal",
            String,
            false,
            "A file each event is also appended to, as one JSON line, before the view applies it. A change restarts the view.",
        )
        .change(ChangeClass::Runtime),
        Field::on_permanent_failure(),
    ])
}

/// The results view's configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultsViewConfig {
    /// Free text.
    #[serde(default)]
    pub note: String,
    /// The file each event is also appended to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal: Option<String>,
    /// What the graph does with an input that can never be applied.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
}

impl ResultsViewConfig {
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

/// One element in a results view's journal: its namespace and ID, and its
/// image (none when it was removed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalElement {
    /// The element's namespace.
    pub namespace: String,
    /// The element's ID.
    pub id: String,
    /// Its image; none when it was removed.
    pub image: Option<Image>,
}

/// One line of a results view's journal: an event, as [`ViewEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum JournalLine {
    /// The input's results were replaced by its producer's current contents.
    Replaced {
        /// The input.
        input: String,
        /// Its results now.
        results: Vec<JournalElement>,
    },
    /// One element of the input changed.
    Changed {
        /// The input.
        input: String,
        /// The element after the change.
        element: JournalElement,
    },
    /// The input is no longer connected.
    Disconnected {
        /// The input.
        input: String,
    },
}

impl JournalLine {
    fn new(event: &ViewEvent) -> Self {
        let element = |(namespace, id): &(String, String), image: Option<&Image>| JournalElement {
            namespace: namespace.clone(),
            id: id.clone(),
            image: image.cloned(),
        };
        match event {
            ViewEvent::Replaced { input, results } => Self::Replaced {
                input: input.clone(),
                results: results
                    .iter()
                    .map(|(key, image)| element(key, Some(image)))
                    .collect(),
            },
            ViewEvent::Changed {
                input,
                element: key,
                after,
                ..
            } => Self::Changed {
                input: input.clone(),
                element: element(key, after.as_ref()),
            },
            ViewEvent::Disconnected { input } => Self::Disconnected {
                input: input.clone(),
            },
        }
    }
}

/// Appends `events` to `journal`, if there is one.
fn journal(journal: Option<&str>, events: &[ViewEvent]) -> Result<()> {
    let Some(journal) = journal else {
        return Ok(());
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(journal)
        .with_context(|| format!("opening the journal {journal}"))?;
    for event in events {
        let mut line = serde_json::to_vec(&JournalLine::new(event))?;
        line.push(b'\n');
        file.write_all(&line)?;
    }
    file.sync_data()?;
    Ok(())
}

/// Reads the events a results view's journal file holds; none when there is
/// no file.
///
/// # Errors
///
/// When the file cannot be read or a line is not an event.
pub fn read_journal(path: &std::path::Path) -> Result<Vec<JournalLine>> {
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

fn assess(request: &UpdateRequest) -> Result<Assessment> {
    let (current, proposed) = update_planning::configurations(request, ResultsViewConfig::parse)?;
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

/// The element `change` is about and its image after it (none when it is
/// removed), given the elements `held`.
fn applied(
    change: SourceChange,
    held: &BTreeMap<(String, String), Image>,
) -> Result<((String, String), Option<Image>)> {
    let key = |metadata: &ElementMetadata| {
        (
            metadata.reference.namespace.to_string(),
            metadata.reference.element_id.to_string(),
        )
    };
    let image = |metadata: &ElementMetadata, properties| Image {
        labels: metadata.labels.iter().map(ToString::to_string).collect(),
        properties,
    };
    let text = |properties: serde_json::Map<String, serde_json::Value>| {
        properties
            .into_iter()
            .map(|(name, value)| (name, value.to_string()))
            .collect::<BTreeMap<_, _>>()
    };
    Ok(match change {
        SourceChange::Insert { element } | SourceChange::Replace { element } => {
            let properties = text(serde_json::Map::from(element.properties()));
            (
                key(element.metadata()),
                Some(image(element.metadata(), properties)),
            )
        }
        SourceChange::Update {
            element,
            removed_properties,
        } => {
            let element_key = key(element.metadata());
            let mut properties = held
                .get(&element_key)
                .map(|before| before.properties.clone())
                .unwrap_or_default();
            properties.retain(|name, _| !removed_properties.contains(name));
            properties.extend(text(serde_json::Map::from(element.properties())));
            (element_key, Some(image(element.metadata(), properties)))
        }
        SourceChange::Delete { metadata } => (key(&metadata), None),
        SourceChange::Future { .. } => {
            anyhow::bail!("the results view does not take scheduled re-evaluations")
        }
    })
}

struct ResultsViewReaction {
    descriptor: ComponentDescriptor,
    config: ResultsViewConfig,
    view: Arc<ResultsView>,
    running: bool,
    paused: bool,
    /// The inputs whose starting state this activation has begun: the first
    /// snapshot of an input replaces what the view holds for it, later ones
    /// add to it.
    seeded: BTreeSet<String>,
}

impl ResultsViewReaction {
    fn new(descriptor: ComponentDescriptor, config: ResultsViewConfig) -> Result<Self> {
        let view = control::results_view(descriptor.id().as_str())?;
        view.object()?;
        Ok(Self {
            descriptor,
            config,
            view,
            running: false,
            paused: false,
            seeded: BTreeSet::new(),
        })
    }

    fn changes(input: &InputEnvelope) -> Result<(String, Vec<SourceChange>)> {
        anyhow::ensure!(
            input.port.as_str() == "in",
            "unknown results view input port"
        );
        let envelope: &ChangeEnvelope = &input.envelope;
        Ok((
            envelope.system().stream().to_string(),
            GraphChangeCodec::decode_changes(envelope)?,
        ))
    }
}

#[async_trait]
impl PluginComponent for ResultsViewReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.config)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    fn input_bindings(&mut self) -> Option<&mut dyn PluginInputBindings> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, dispose);
    async fn start(&mut self, _ctx: &mut StartContext) -> LifecycleResult {
        if self.running {
            return Err(anyhow::anyhow!("the results view already started").into());
        }
        self.running = true;
        self.paused = false;
        self.seeded.clear();
        Ok(())
    }
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.paused = true;
        Ok(())
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused = false;
        Ok(())
    }
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.running = false;
        self.paused = false;
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for ResultsViewReaction {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let current = ResultsViewConfig::parse(&update.request.current.configuration)
            .map_err(ApplyError::refused)?;
        let proposed = ResultsViewConfig::parse(&update.request.proposed.configuration)
            .map_err(ApplyError::refused)?;
        update_planning::confirm_update(update, "results view", current == self.config, || {
            assess(&update.request).map_err(ApplyError::refused)
        })?;
        update_planning::ensure_plan_boundary(&update.plan, ctx.boundary())?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "results view",
            self.running,
            self.paused,
        )? {
            InstanceBoundary::Pause | InstanceBoundary::Stop => self.config = proposed,
        }
        Ok(())
    }
}

#[async_trait]
impl PluginInputBindings for ResultsViewReaction {
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> Result<()> {
        let bound: BTreeSet<String> = bindings
            .iter()
            .map(|binding| binding.stream.to_string())
            .collect();
        let file = self.config.journal.clone();
        self.view.apply(|results| {
            let gone: Vec<String> = results
                .keys()
                .filter(|input| !bound.contains(*input))
                .cloned()
                .collect();
            let events: Vec<ViewEvent> = gone
                .into_iter()
                .map(|input| ViewEvent::Disconnected { input })
                .collect();
            journal(file.as_deref(), &events)?;
            for event in &events {
                if let ViewEvent::Disconnected { input } = event {
                    results.remove(input);
                }
            }
            Ok(((), events))
        })
    }
}

#[async_trait]
impl SnapshotConsumer for ResultsViewReaction {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> Result<()> {
        anyhow::ensure!(self.running, "the results view is not running");
        let (stream, changes) = Self::changes(&input)?;
        let first = self.seeded.insert(stream.clone());
        let file = self.config.journal.clone();
        self.view.apply(|results| {
            let mut held = results.get(&stream).cloned().unwrap_or_default();
            if first {
                held.clear();
            }
            for change in changes {
                let (element, after) = applied(change, &held)?;
                match after {
                    Some(after) => held.insert(element, after),
                    None => held.remove(&element),
                };
            }
            let event = ViewEvent::Replaced {
                input: stream.clone(),
                results: held.clone(),
            };
            journal(file.as_deref(), std::slice::from_ref(&event))?;
            results.insert(stream, held);
            Ok(((), vec![event]))
        })
    }
}

#[async_trait]
impl PluginReaction for ResultsViewReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        (port.as_str() == "in").then_some(self as &mut dyn SnapshotConsumer)
    }

    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        anyhow::ensure!(self.running, "the results view is not running");
        let (stream, changes) = Self::changes(&input)?;
        let file = self.config.journal.clone();
        self.view.apply(|results| {
            let mut held = results.get(&stream).cloned().unwrap_or_default();
            let mut events = Vec::with_capacity(changes.len());
            for change in changes {
                let (element, after) = applied(change, &held)?;
                let before = match &after {
                    Some(after) => held.insert(element.clone(), after.clone()),
                    None => held.remove(&element),
                };
                events.push(ViewEvent::Changed {
                    input: stream.clone(),
                    element,
                    before,
                    after,
                });
            }
            journal(file.as_deref(), &events)?;
            results.insert(stream, held);
            Ok(((), events))
        })
    }
}

/// Creates [`TEST_RESULTS_VIEW`] reactions.
pub struct ResultsViewReactionFactory;

impl Factory for ResultsViewReactionFactory {
    /// Inputs are not keyed on producer identity.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config = ResultsViewConfig::parse(&request.request.configuration)?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }

    fn configuration(&self) -> Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        use drasi_plugin_sdk::contracts::ComponentUpdateMode::*;
        FactoryMetadata::reaction(
            TEST_RESULTS_VIEW,
            &definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            management: true,
            update_modes: vec![InPlace, Restart, Recreate],
            erases_owned_state: true,
            snapshot_inputs: vec![PortId::input()],
            input_binding_updates: true,
            ..Capabilities::default()
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        Ok(Component::Reaction(Box::new(ResultsViewReaction::new(
            self.metadata().descriptor(request.id.clone())?,
            ResultsViewConfig::parse(&request.configuration)?,
        )?))
        .into())
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
}

impl UpdatePlanner for ResultsViewReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
}
