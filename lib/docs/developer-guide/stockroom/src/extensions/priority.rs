// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.continuous-model/reorder-priority`: a continuous model that maintains one
//! Reorder node, with a priority, for each product below its minimum.

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    definition::RecordNamespace, BootstrapStatus, ComponentDescription, ComponentDescriptor,
    GraphChangeCodec, GraphProducerIdentity, GraphProducerProgress, InputEnvelope, OutputEnvelope,
    PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{
    wire::{kind_lists, CreateRequest, DeclareRequest},
    BootstrapInput, BoundedBootstrapCuts, Capabilities, Component, ControlSender, CreatedComponent,
    Factory, FactoryMetadata, PluginBootstrapInput, PluginComponent, PluginContinuousModel,
    ServiceBindings,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

const REORDER_PRIORITY: &str = "stockroom.continuous-model/reorder-priority";

// ANCHOR: priority-configuration
fn urgent_percent() -> i64 {
    50
}

/// `urgentPercent` is unmarked, so it is a state setting: the reorders the
/// model holds were prioritized with the old value.
fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::definition::DerivedSetting;
    Schema::new([
        Field::new("stream", String, true, "The stream of the `out` port.")
            .derived(DerivedSetting::Stream),
        Field::new(
            "bootstrap",
            Boolean,
            false,
            "Load the input's current state at every start, before live input.",
        )
        .default(false)
        .derived(DerivedSetting::Bootstrap),
        Field::new(
            "urgentPercent",
            Integer,
            false,
            "A reorder is urgent when the quantity is below this percentage of the minimum.",
        )
        .default(urgent_percent())
        .minimum(1)
        .maximum(100),
    ])
}
// ANCHOR_END: priority-configuration

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    stream: StreamId,
    #[serde(default)]
    bootstrap: bool,
    #[serde(default = "urgent_percent")]
    urgent_percent: i64,
}

// ANCHOR: priority-factory
pub(crate) struct ReorderPriorityFactory;

impl Factory for ReorderPriorityFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(REORDER_PRIORITY, &schema())
            .with_capabilities(Capabilities {
                // The input's current state arrives on `in` at every start,
                // when the derived `bootstrap` setting asks for it.
                bounded_bootstrap: Some(PortId::input()),
                bootstrap_optional: true,
                ..Capabilities::default()
            })
            // Each Reorder node is keyed by this component's ID and the SKU.
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(kind_lists::volatile_continuous_model())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// The model keeps its state in memory, so its output carries a new
    /// volatile identity every time it is built. Its input initializes from
    /// the producer's current state exactly when `bootstrap` is on.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration: Configuration =
            serde_json::from_value(request.request.configuration.clone())?;
        Ok(request.volatile_continuous_model().with_relations(
            ComponentDescription::undeclared().with_upstream_initial_state(configuration.bootstrap),
        ))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let model = ReorderPriority {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: serde_json::from_value(request.configuration.clone())?,
            products: BTreeMap::new(),
            reorders: BTreeMap::new(),
            scope: request.scope.as_ref().map_or_else(
                || ("volatile".to_owned(), "volatile".to_owned()),
                |scope| (scope.instance_id.clone(), scope.graph_id.clone()),
            ),
            identity: None,
            sequence: 0,
            cuts: BoundedBootstrapCuts::default(),
            initialized: false,
            running: false,
        };
        Ok(Component::ContinuousModel(Box::new(model)).into())
    }
}
// ANCHOR_END: priority-factory

/// What the model knows of one product.
#[derive(Clone, Copy, Default)]
struct Stock {
    quantity: i64,
    minimum: i64,
}

// ANCHOR: priority-state
struct ReorderPriority {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    /// Every product's stock, by SKU, so that a change carrying only some
    /// properties can be completed.
    products: BTreeMap<String, Stock>,
    /// The Reorder nodes the model has published, by SKU.
    reorders: BTreeMap<String, Reorder>,
    /// The instance and graph the model runs in, which scope its output's
    /// numbering.
    scope: (String, String),
    /// The output's identity, with the incarnation of the first start.
    identity: Option<GraphProducerIdentity>,
    sequence: u64,
    /// The input positions this activation's starting state already covers.
    cuts: BoundedBootstrapCuts,
    /// This activation's starting state has been loaded, or none is
    /// configured.
    initialized: bool,
    /// Started and not stopped since, so a second start is refused.
    running: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Reorder {
    quantity: i64,
    minimum: i64,
    priority: &'static str,
}
// ANCHOR_END: priority-state

// ANCHOR: priority-lifecycle
#[async_trait]
impl PluginComponent for ReorderPriority {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);

    async fn start(&mut self, context: &mut StartContext) -> LifecycleResult {
        // A second start while running is a host error, not a no-op.
        if self.running {
            return Err(anyhow::anyhow!("the reorder-priority model is already running").into());
        }
        // A model rebuilt in a running host continues its output's numbering.
        if let Some(floor) = context.output_sequence_floors().get(&PortId::output()) {
            self.sequence = self.sequence.max(*floor);
        }
        if self.identity.is_none() {
            self.identity = Some(GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.configuration.stream.clone(),
                context.output_incarnation(&PortId::output())?,
            )?);
        }
        // With a starting state, every activation rebuilds from it: the
        // graph delivers the input's current state before any live input.
        self.cuts = BoundedBootstrapCuts::default();
        self.initialized = !self.configuration.bootstrap;
        if self.configuration.bootstrap {
            self.products.clear();
            self.reorders.clear();
        }
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
}
// ANCHOR_END: priority-lifecycle

// ANCHOR: priority-transform
#[async_trait]
impl PluginContinuousModel for ReorderPriority {
    fn bootstrap_input(&mut self) -> Option<BootstrapInput<'_>> {
        Some(BootstrapInput::Bounded(self))
    }

    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            input.port == PortId::input(),
            "unknown input port {}",
            input.port
        );
        // The starting state already holds what this input carries.
        if self.cuts.covers(&input.envelope)? {
            return Ok(Vec::new());
        }
        let changes: Vec<_> = GraphChangeCodec::decode_changes(&input.envelope)?
            .iter()
            .filter_map(|change| self.apply(change))
            .collect();
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        self.sequence += 1;
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            self.configuration.stream.clone(),
            self.sequence,
        )?;
        let identity = self
            .identity
            .as_ref()
            .context("the model has not started")?;
        GraphProducerProgress::annotate(&mut envelope, identity, self.sequence)?;
        Ok(vec![OutputEnvelope {
            execution_context: input.execution_context,
            port: PortId::output(),
            envelope,
        }])
    }
}
// ANCHOR_END: priority-transform

// ANCHOR: priority-apply
impl ReorderPriority {
    /// Applies one input change to the products and reorders, and returns
    /// the change to the model's output, if any.
    fn apply(&mut self, change: &SourceChange) -> Option<SourceChange> {
        // Products are keyed by the element's ID, the SKU, so an update that
        // carries only some properties still finds its product. Each output
        // keeps the input change's time.
        let (sku, stock, time) = match change {
            SourceChange::Insert { element }
            | SourceChange::Update { element, .. }
            | SourceChange::Replace { element } => {
                let metadata = element.metadata();
                let sku = metadata.reference.element_id.to_string();
                let previous = self.products.get(&sku).copied().unwrap_or_default();
                let stock = Stock {
                    quantity: integer(element, "quantity").unwrap_or(previous.quantity),
                    minimum: integer(element, "minimum").unwrap_or(previous.minimum),
                };
                self.products.insert(sku.clone(), stock);
                (sku, Some(stock), metadata.effective_from)
            }
            SourceChange::Delete { metadata } => {
                let sku = metadata.reference.element_id.to_string();
                self.products.remove(&sku);
                (sku, None, metadata.effective_from)
            }
            SourceChange::Future { .. } => return None,
        };
        let reorder = stock
            .filter(|stock| stock.quantity < stock.minimum)
            .map(|stock| self.reorder(stock));
        let output = match (self.reorders.get(&sku), reorder) {
            (None, Some(new)) => SourceChange::Insert {
                element: self.element(&sku, &new, time),
            },
            (Some(old), Some(new)) if old != &new => SourceChange::Replace {
                element: self.element(&sku, &new, time),
            },
            (Some(_), None) => SourceChange::Delete {
                metadata: self.metadata(&sku, time),
            },
            _ => return None,
        };
        match reorder {
            Some(new) => self.reorders.insert(sku, new),
            None => self.reorders.remove(&sku),
        };
        Some(output)
    }
}
// ANCHOR_END: priority-apply

// ANCHOR: priority-bootstrap
/// The input's current state, loaded at every start when the derived
/// `bootstrap` setting is on.
#[async_trait]
impl PluginBootstrapInput<BoundedBootstrapCuts> for ReorderPriority {
    fn bootstrap_status(&self) -> anyhow::Result<BootstrapStatus> {
        Ok(BootstrapStatus {
            configured: self.configuration.bootstrap,
            complete: !self.configuration.bootstrap || self.initialized,
            reset_allowed: false,
        })
    }

    /// One batch of the starting state. The model learns the stock and its
    /// reorders but publishes nothing: a starting state is not a change.
    async fn bootstrap(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(!self.initialized, "the starting state is already loaded");
        for change in GraphChangeCodec::decode_changes(&input.envelope)? {
            self.apply(&change);
        }
        Ok(())
    }

    /// The whole starting state has arrived; `cuts` say which live input it
    /// already covers.
    async fn bootstrap_completed(&mut self, cuts: BoundedBootstrapCuts) -> anyhow::Result<()> {
        self.cuts = cuts;
        self.initialized = true;
        Ok(())
    }
}
// ANCHOR_END: priority-bootstrap

impl ReorderPriority {
    fn reorder(&self, stock: Stock) -> Reorder {
        let urgent = stock.quantity * 100 < stock.minimum * self.configuration.urgent_percent;
        Reorder {
            quantity: stock.quantity,
            minimum: stock.minimum,
            priority: if urgent { "urgent" } else { "normal" },
        }
    }

    fn metadata(&self, sku: &str, time: u64) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new(self.descriptor.id().as_str(), sku),
            labels: Arc::from([Arc::from("Reorder")]),
            effective_from: time,
        }
    }

    fn element(&self, sku: &str, reorder: &Reorder, time: u64) -> Element {
        let mut properties = ElementPropertyMap::new();
        properties.insert("sku", ElementValue::String(Arc::from(sku)));
        properties.insert("quantity", ElementValue::Integer(reorder.quantity));
        properties.insert("minimum", ElementValue::Integer(reorder.minimum));
        properties.insert(
            "priority",
            ElementValue::String(Arc::from(reorder.priority)),
        );
        Element::Node {
            metadata: self.metadata(sku, time),
            properties,
        }
    }
}

fn properties(element: &Element) -> &ElementPropertyMap {
    match element {
        Element::Node { properties, .. } | Element::Relation { properties, .. } => properties,
    }
}

fn integer(element: &Element, name: &str) -> Option<i64> {
    match properties(element).get(name) {
        Some(ElementValue::Integer(value)) => Some(*value),
        _ => None,
    }
}
