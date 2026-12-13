// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The map-filter (`drasi.test/map-filter`): a stateless transformer. It
//! passes the changes of the elements whose ID is `k<n>` with
//! `n mod modulus = remainder`, relabels them with `label` and multiplies
//! their `value` property by `scale`. Elements keep their identity. It keeps
//! no state and supplies no starting state to its readers.
//!
//! | Setting | Plan |
//! |---|---|
//! | `modulus`, `remainder` | in place (later changes are filtered by the new rule) |
//! | `scale` | restart |
//! | `label` | recreated |

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::definition::{DerivedSetting, RecordNamespace};
use drasi_plugin_sdk::contracts::{
    ChangeClass, ComponentDescriptor, ComponentUpdateMode, ConfigurationRefusal, GraphChangeCodec,
    InputEnvelope, InstanceDeclaration, OutputEnvelope, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{
    ApplyContext, ApplyError, Assessment, LifecycleResult, PauseContext, ResumeContext,
    StartContext, StopContext, UpdateBoundary,
};
use drasi_plugin_sdk::types::models::{Element, ElementValue, SourceChange};
use drasi_plugin_sdk::update_planning::{self, BoundaryPlanner, InstanceBoundary};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    wire::{ApplyUpdateRequest, CreateRequest, DeclareRequest, UpdateRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginComponent, PluginManagement, PluginTransformer, ServiceBindings, UpdatePlanner,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::script;

/// The transformer's factory kind.
pub const TEST_MAP_FILTER: &str = "drasi.test/map-filter";

pub(crate) fn definition() -> Schema {
    use ValueType::*;
    Schema::new([
        Field::new("stream", String, true, "The output stream.").derived(DerivedSetting::Stream),
        Field::new(
            "modulus",
            Integer,
            true,
            "Passes elements k<n> with n mod modulus = remainder. A change applies in place.",
        )
        .minimum(1)
        .maximum(u64::from(u32::MAX))
        .change(ChangeClass::Live),
        Field::new(
            "remainder",
            Integer,
            true,
            "See modulus. A change applies in place.",
        )
        .minimum(0)
        .maximum(u64::from(u32::MAX))
        .change(ChangeClass::Live),
        Field::new(
            "scale",
            Integer,
            true,
            "Multiplies the value property. A change restarts the transformer.",
        )
        .minimum(i64::MIN)
        .maximum(i64::MAX as u64)
        .change(ChangeClass::Runtime),
        Field::new(
            "label",
            String,
            true,
            "The label of every output element. A change recreates the transformer.",
        )
        .change(ChangeClass::Runtime),
    ])
}

/// The map-filter's configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MapFilterConfig {
    /// The output stream.
    pub stream: StreamId,
    /// The filter's modulus.
    pub modulus: u32,
    /// The filter's remainder.
    pub remainder: u32,
    /// The value multiplier.
    pub scale: i64,
    /// The output label.
    pub label: String,
}

impl MapFilterConfig {
    fn parse(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(config.modulus > 0, "modulus", "modulus must be positive")?;
        ConfigurationRefusal::ensure(!config.label.is_empty(), "label", "label must not be empty")?;
        Ok(config)
    }

    /// Whether the element `id` passes.
    pub fn passes(&self, id: &str) -> bool {
        script::key_of(id).is_some_and(|key| key % self.modulus == self.remainder)
    }
}

fn assess(request: &UpdateRequest) -> Result<Assessment> {
    let (current, proposed) = update_planning::configurations(request, MapFilterConfig::parse)?;
    anyhow::ensure!(
        current.stream == proposed.stream,
        "the map-filter's stream cannot change"
    );
    let mut planner = BoundaryPlanner::default();
    planner.field(
        "modulus",
        current.modulus != proposed.modulus || current.remainder != proposed.remainder,
        UpdateBoundary::Pause,
    );
    planner.field(
        "scale",
        current.scale != proposed.scale,
        UpdateBoundary::Stop,
    );
    planner.field(
        "label",
        current.label != proposed.label,
        UpdateBoundary::Replace,
    );
    planner.field(
        "inputs",
        update_planning::inputs_changed(request),
        UpdateBoundary::Replace,
    );
    Ok(planner.assessment())
}

fn map(config: &MapFilterConfig, element: &Element) -> Element {
    let mut element = element.clone();
    match &mut element {
        Element::Node {
            metadata,
            properties,
        }
        | Element::Relation {
            metadata,
            properties,
            ..
        } => {
            metadata.labels = Arc::from([Arc::from(config.label.as_str())]);
            if let Some(ElementValue::Integer(value)) = properties.get("value").cloned() {
                properties.insert(
                    "value",
                    ElementValue::Integer(value.saturating_mul(config.scale)),
                );
            }
        }
    }
    element
}

struct MapFilter {
    descriptor: ComponentDescriptor,
    config: MapFilterConfig,
    sequence: u64,
    running: bool,
    paused: bool,
}

#[async_trait]
impl PluginComponent for MapFilter {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.config)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, dispose);
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        self.sequence = ctx
            .output_sequence_floors()
            .get(&PortId::output())
            .copied()
            .unwrap_or(0);
        self.running = true;
        self.paused = false;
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
impl PluginManagement for MapFilter {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let current = MapFilterConfig::parse(&update.request.current.configuration)
            .map_err(ApplyError::refused)?;
        let proposed = MapFilterConfig::parse(&update.request.proposed.configuration)
            .map_err(ApplyError::refused)?;
        update_planning::confirm_update(update, "map-filter", current == self.config, || {
            assess(&update.request).map_err(ApplyError::refused)
        })?;
        update_planning::ensure_plan_boundary(&update.plan, ctx.boundary())?;
        match update_planning::instance_boundary(
            ctx.boundary(),
            "map-filter",
            self.running,
            self.paused,
        )? {
            InstanceBoundary::Pause | InstanceBoundary::Stop => self.config = proposed,
        }
        Ok(())
    }
}

#[async_trait]
impl PluginTransformer for MapFilter {
    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            input.port == PortId::input(),
            "unknown map-filter input port {}",
            input.port
        );
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        let mut output = Vec::with_capacity(changes.len());
        for change in changes {
            match change {
                SourceChange::Insert { element }
                    if self.config.passes(&element.reference().element_id) =>
                {
                    output.push(SourceChange::Insert {
                        element: map(&self.config, &element),
                    });
                }
                SourceChange::Replace { element }
                    if self.config.passes(&element.reference().element_id) =>
                {
                    output.push(SourceChange::Replace {
                        element: map(&self.config, &element),
                    });
                }
                SourceChange::Update {
                    element,
                    removed_properties,
                } if self.config.passes(&element.reference().element_id) => {
                    output.push(SourceChange::Update {
                        element: map(&self.config, &element),
                        removed_properties,
                    });
                }
                SourceChange::Delete { mut metadata }
                    if self.config.passes(&metadata.reference.element_id) =>
                {
                    metadata.labels = Arc::from([Arc::from(self.config.label.as_str())]);
                    output.push(SourceChange::Delete { metadata });
                }
                SourceChange::Insert { .. }
                | SourceChange::Replace { .. }
                | SourceChange::Update { .. }
                | SourceChange::Delete { .. } => {}
                SourceChange::Future { .. } => {
                    anyhow::bail!("the map-filter does not take scheduled re-evaluations")
                }
            }
        }
        if output.is_empty() {
            return Ok(Vec::new());
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("the map-filter's output sequence is exhausted")?;
        let envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &output,
            self.config.stream.clone(),
            self.sequence,
        )?;
        Ok(vec![OutputEnvelope::new(PortId::output(), envelope)])
    }
}

/// Creates [`TEST_MAP_FILTER`] transformers.
pub struct MapFilterTransformerFactory;

impl Factory for MapFilterTransformerFactory {
    /// Outputs carry a producer identity that is new on every construction.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        MapFilterConfig::parse(&request.request.configuration)?;
        Ok(request.volatile_transformer())
    }

    fn configuration(&self) -> Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(TEST_MAP_FILTER, &definition())
            .with_capabilities(Capabilities {
                management: true,
                update_modes: vec![
                    ComponentUpdateMode::InPlace,
                    ComponentUpdateMode::Restart,
                    ComponentUpdateMode::Recreate,
                ],
                ..Capabilities::default()
            })
            .with_record_namespace(RecordNamespace::FromInput)
            .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::volatile_transformer())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        Ok(Component::Transformer(Box::new(MapFilter {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            config: MapFilterConfig::parse(&request.configuration)?,
            sequence: 0,
            running: false,
            paused: false,
        }))
        .into())
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
}

impl UpdatePlanner for MapFilterTransformerFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        assess(request)
    }
}
