// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.continuous-model/reorder-priority`: a continuous model that maintains one
//! Reorder node, with a priority, for each product below its minimum.

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    definition::RecordNamespace, ComponentDescriptor, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, InputEnvelope, OutputEnvelope, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{
    wire::{kind_lists, CreateRequest, DeclareRequest},
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginComponent,
    PluginContinuousModel, ServiceBindings,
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
    #[serde(default = "urgent_percent")]
    urgent_percent: i64,
}

// ANCHOR: priority-factory
pub(crate) struct ReorderPriorityFactory;

impl Factory for ReorderPriorityFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(REORDER_PRIORITY, &schema())
            // Each Reorder node is keyed by this component's ID and the SKU.
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(kind_lists::volatile_continuous_model())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// The model keeps its state in memory, so its output carries a new
    /// volatile identity every time it is built.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        serde_json::from_value::<Configuration>(request.request.configuration.clone())?;
        Ok(request.volatile_continuous_model())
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
        if self.identity.is_none() {
            self.identity = Some(GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.configuration.stream.clone(),
                context.output_incarnation(&PortId::output())?,
            )?);
        }
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        Ok(())
    }
}
// ANCHOR_END: priority-lifecycle

// ANCHOR: priority-transform
#[async_trait]
impl PluginContinuousModel for ReorderPriority {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            input.port == PortId::input(),
            "unknown input port {}",
            input.port
        );
        let mut changes = Vec::new();
        for change in GraphChangeCodec::decode_changes(&input.envelope)? {
            let (sku, stock) = match &change {
                SourceChange::Insert { element }
                | SourceChange::Update { element, .. }
                | SourceChange::Replace { element } => {
                    let Some(sku) = string(element, "sku") else {
                        continue;
                    };
                    let previous = self.products.get(&sku).copied().unwrap_or_default();
                    let stock = Stock {
                        quantity: integer(element, "quantity").unwrap_or(previous.quantity),
                        minimum: integer(element, "minimum").unwrap_or(previous.minimum),
                    };
                    self.products.insert(sku.clone(), stock);
                    (sku, Some(stock))
                }
                SourceChange::Delete { metadata } => {
                    let sku = metadata.reference.element_id.to_string();
                    self.products.remove(&sku);
                    (sku, None)
                }
                SourceChange::Future { .. } => continue,
            };
            let reorder = stock
                .filter(|stock| stock.quantity < stock.minimum)
                .map(|stock| self.reorder(stock));
            match (self.reorders.get(&sku), reorder) {
                (None, Some(new)) => changes.push(SourceChange::Insert {
                    element: self.element(&sku, &new),
                }),
                (Some(old), Some(new)) if old != &new => changes.push(SourceChange::Replace {
                    element: self.element(&sku, &new),
                }),
                (Some(_), None) => changes.push(SourceChange::Delete {
                    metadata: self.metadata(&sku),
                }),
                _ => continue,
            }
            match reorder {
                Some(new) => self.reorders.insert(sku, new),
                None => self.reorders.remove(&sku),
            };
        }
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

impl ReorderPriority {
    fn reorder(&self, stock: Stock) -> Reorder {
        let urgent = stock.quantity * 100 < stock.minimum * self.configuration.urgent_percent;
        Reorder {
            quantity: stock.quantity,
            minimum: stock.minimum,
            priority: if urgent { "urgent" } else { "normal" },
        }
    }

    fn metadata(&self, sku: &str) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new(self.descriptor.id().as_str(), sku),
            labels: Arc::from([Arc::from("Reorder")]),
            effective_from: self.sequence + 1,
        }
    }

    fn element(&self, sku: &str, reorder: &Reorder) -> Element {
        let mut properties = ElementPropertyMap::new();
        properties.insert("sku", ElementValue::String(Arc::from(sku)));
        properties.insert("quantity", ElementValue::Integer(reorder.quantity));
        properties.insert("minimum", ElementValue::Integer(reorder.minimum));
        properties.insert(
            "priority",
            ElementValue::String(Arc::from(reorder.priority)),
        );
        Element::Node {
            metadata: self.metadata(sku),
            properties,
        }
    }
}

fn properties(element: &Element) -> &ElementPropertyMap {
    match element {
        Element::Node { properties, .. } | Element::Relation { properties, .. } => properties,
    }
}

fn string(element: &Element, name: &str) -> Option<String> {
    match properties(element).get(name) {
        Some(ElementValue::String(value)) => Some(value.to_string()),
        _ => None,
    }
}

fn integer(element: &Element, name: &str) -> Option<i64> {
    match properties(element).get(name) {
        Some(ElementValue::Integer(value)) => Some(*value),
        _ => None,
    }
}
