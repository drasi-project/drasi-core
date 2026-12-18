// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.continuous-model/stored-priority`: the reorder-priority model on the plugin
//! SDK's stateful continuous model runtime. Its products and reorders live in
//! the store its definition names, so on a persistent store they survive a
//! restart, and the runtime gives its subscribers starting state and replays
//! output they had not confirmed.

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::definition::{DerivedSetting, RecordNamespace};
use drasi_plugin_sdk::contracts::{
    ChangeEnvelope, ComponentId, ConfigurationRefusal, GraphChangeCodec, InstanceDeclaration,
    StreamId,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    continuous_model::{
        self, derive_output, ContinuousModelLogic, HostState, ModelState, Observations,
        OutputRetention, QueryObservationPhase, StatefulContinuousModel,
    },
    wire::{CreateRequest, DeclareRequest},
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostProcessingContext,
    ServiceBindings,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const STORED_PRIORITY: &str = "stockroom.continuous-model/stored-priority";

/// The table of current reorders, keyed by SKU.
const REORDERS: &str = "stored-priority/reorders";

fn urgent_percent() -> i64 {
    50
}

// ANCHOR: stored-configuration
/// The model's own settings, then the runtime's shared ones: `bootstrap`,
/// `volatile`, `recovery`, `outboxCapacity` and the rest.
fn schema() -> Schema {
    Schema::new(
        [
            Field::new(
                "stream",
                ValueType::String,
                true,
                "The stream of the `out` port.",
            )
            .derived(DerivedSetting::Stream),
            Field::new(
                "urgentPercent",
                ValueType::Integer,
                false,
                "A reorder is urgent when the quantity is below this percentage of the minimum.",
            )
            .default(urgent_percent())
            .minimum(1)
            .maximum(100),
        ]
        .into_iter()
        .chain(continuous_model::configuration_fields(
            OutputRetention::default(),
        )),
    )
}
// ANCHOR_END: stored-configuration

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    stream: StreamId,
    #[serde(default = "urgent_percent")]
    urgent_percent: i64,
}

// ANCHOR: stored-parse
impl Configuration {
    /// The model's own settings; the runtime parses its shared ones.
    fn parse(configuration: &serde_json::Value) -> anyhow::Result<Self> {
        let mut fields = configuration
            .as_object()
            .context("the configuration must be an object")?
            .clone();
        for field in continuous_model::OPTION_FIELDS {
            fields.remove(field);
        }
        let configuration: Self = serde_json::from_value(serde_json::Value::Object(fields))?;
        ConfigurationRefusal::ensure(
            (1..=100).contains(&configuration.urgent_percent),
            "urgentPercent",
            "urgentPercent must be 1 to 100",
        )?;
        Ok(configuration)
    }
}
// ANCHOR_END: stored-parse

// ANCHOR: stored-factory
pub(crate) struct StoredPriorityFactory;

impl Factory for StoredPriorityFactory {
    /// The runtime's capabilities: snapshots and replay of the output, and
    /// state in the store the definition names.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STORED_PRIORITY, &schema())
            .with_capabilities(continuous_model::capabilities(false))
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }

    fn configuration(&self) -> Schema {
        schema()
    }

    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        Configuration::parse(&request.request.configuration)?;
        continuous_model::declare(request)
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        continuous_model::validate_reconstruction(request)?;
        let configuration = Configuration::parse(&request.configuration)?;
        let settings = continuous_model::Settings {
            stream: configuration.stream.clone(),
            capacity: continuous_model::output_capacity(request)?,
            dataset: request.id.to_string(),
            // Saved state is reused only while this value is the same.
            identity: serde_json::json!({"urgentPercent": configuration.urgent_percent}),
            source_transactions: None,
        };
        let logic = StoredPriority {
            namespace: request.id.to_string(),
            configuration,
            state: HostState::default(),
        };
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("the stored priority model requires host-owned processing")?,
                logic,
                settings,
            )?))
            .into(),
        )
    }
}
// ANCHOR_END: stored-factory

/// One product's reorder, as it is stored.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Reorder {
    quantity: i64,
    minimum: i64,
    priority: String,
}

struct StoredPriority {
    namespace: String,
    configuration: Configuration,
    /// The host's element index and named tables.
    state: HostState,
}

// ANCHOR: stored-logic
#[async_trait]
impl ContinuousModelLogic for StoredPriority {
    type State = ();
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    fn bind(&self, context: &Arc<HostProcessingContext>) -> anyhow::Result<Box<dyn Send>> {
        self.state.bind(context)
    }

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> anyhow::Result<Arc<()>> {
        Ok(Arc::new(()))
    }

    fn prepare(
        &self,
        input: &ChangeEnvelope,
        _scope: Option<ComponentId>,
        _source: Option<ComponentId>,
        _phase: QueryObservationPhase,
    ) -> anyhow::Result<Vec<SourceChange>> {
        Ok(GraphChangeCodec::decode_changes(input)?)
    }

    /// Applies a batch to the stored products and returns the reorders it
    /// adds, changes or removes. The runtime commits the stored state, the
    /// input position and the output together.
    async fn evaluate(
        &self,
        _state: &(),
        changes: &mut Vec<SourceChange>,
        _phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> anyhow::Result<Vec<SourceChange>> {
        let mut output = Vec::new();
        for input in continuous_model::apply_inputs(&self.state, changes).await? {
            let product = input.current.as_ref().or(input.previous.as_ref());
            let Some(sku) = product.and_then(|product| string(product, "sku")) else {
                continue;
            };
            let reorder = input
                .current
                .as_ref()
                .and_then(|product| self.reorder(product));
            let stored: Option<Reorder> =
                continuous_model::get_value(&self.state, REORDERS, &sku).await?;
            let time = input.effective_from;
            match (&stored, &reorder) {
                (None, Some(new)) => output.push(SourceChange::Insert {
                    element: self.element(&sku, new, time),
                }),
                (Some(old), Some(new)) if old != new => output.push(SourceChange::Replace {
                    element: self.element(&sku, new, time),
                }),
                (Some(_), None) => output.push(SourceChange::Delete {
                    metadata: self.metadata(&sku, time),
                }),
                _ => continue,
            }
            match reorder {
                Some(new) => continuous_model::set_value(&self.state, REORDERS, &sku, &new).await?,
                None => self.state.delete_value(REORDERS, &sku).await?,
            }
        }
        Ok(output)
    }

    fn project(
        &self,
        input: &ChangeEnvelope,
        _changes: Vec<SourceChange>,
        output: Vec<SourceChange>,
        sequence: u64,
    ) -> anyhow::Result<Option<ChangeEnvelope>> {
        derive_output(input, &output, &self.configuration.stream, sequence)
    }
}
// ANCHOR_END: stored-logic

impl StoredPriority {
    /// The product's reorder, when it is below its minimum.
    fn reorder(&self, product: &Element) -> Option<Reorder> {
        let quantity = integer(product, "quantity")?;
        let minimum = integer(product, "minimum")?;
        if quantity >= minimum {
            return None;
        }
        let urgent = quantity * 100 < minimum * self.configuration.urgent_percent;
        Some(Reorder {
            quantity,
            minimum,
            priority: if urgent { "urgent" } else { "normal" }.to_owned(),
        })
    }

    fn metadata(&self, sku: &str, time: u64) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new(&self.namespace, sku),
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
            ElementValue::String(Arc::from(reorder.priority.as_str())),
        );
        Element::Node {
            metadata: self.metadata(sku, time),
            properties,
        }
    }
}

fn string(element: &Element, name: &str) -> Option<String> {
    match element.properties().get(name) {
        Some(ElementValue::String(value)) => Some(value.to_string()),
        _ => None,
    }
}

fn integer(element: &Element, name: &str) -> Option<i64> {
    match element.properties().get(name) {
        Some(ElementValue::Integer(value)) => Some(*value),
        _ => None,
    }
}
