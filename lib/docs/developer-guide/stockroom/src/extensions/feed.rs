// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.source/warehouse-feed`: a source that polls a warehouse's stock file
//! and publishes the difference since its last read as Product changes.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    definition::RecordNamespace, ComponentDescriptor, ConfigurationRefusal, GraphChangeCodec,
    OutputEnvelope, PortId, SourceSchemaReader, StreamId,
};
use drasi_plugin_sdk::lifecycle::{LifecycleError, LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::types::schema::{NodeSchema, PropertySchema, PropertyType, SourceSchema};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginComponent,
    PluginSource, ServiceBindings,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const WAREHOUSE_FEED: &str = "stockroom.source/warehouse-feed";

// ANCHOR: feed-configuration
fn poll_interval_ms() -> u64 {
    500
}

/// The published configuration schema. Unmarked fields are state settings:
/// changing one changes the data the source emits. `pollIntervalMs` is a
/// runtime setting: the source reads it only when it is built.
fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    use drasi_plugin_sdk::contracts::{definition::DerivedSetting, ChangeClass::Runtime};
    Schema::new([
        Field::new("stream", String, true, "The stream of the `out` port.")
            .derived(DerivedSetting::Stream),
        Field::new(
            "path",
            String,
            true,
            "The warehouse's stock file: a JSON array of products.",
        ),
        Field::new(
            "warehouse",
            String,
            false,
            "Publish only this warehouse's products.",
        )
        .default_description("every warehouse"),
        Field::new(
            "pollIntervalMs",
            Integer,
            false,
            "How often the file is read, in milliseconds.",
        )
        .default(poll_interval_ms())
        .minimum(50)
        .change(Runtime),
    ])
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    stream: StreamId,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    warehouse: Option<String>,
    #[serde(default = "poll_interval_ms")]
    poll_interval_ms: u64,
}

impl Configuration {
    /// Parses a configuration and applies the rules the schema cannot express.
    fn parse(value: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        ConfigurationRefusal::ensure(
            configuration.warehouse.as_deref() != Some(""),
            "warehouse",
            "warehouse must not be empty; leave it out for every warehouse",
        )?;
        Ok(configuration)
    }
}
// ANCHOR_END: feed-configuration

// ANCHOR: feed-factory
pub(crate) struct WarehouseFeedFactory;

impl Factory for WarehouseFeedFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(WAREHOUSE_FEED, &schema())
            // Each Product node is keyed by this component's ID and the SKU.
            .with_record_namespace(RecordNamespace::ComponentId)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// The feed numbers its changes again in every process and keeps no
    /// state, so it claims nothing.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Configuration::parse(request.request.configuration.clone())?;
        Ok(request.declaration())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let feed = WarehouseFeed {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: Configuration::parse(request.configuration.clone())?,
            products: BTreeMap::new(),
            sequence: 0,
            running: false,
        };
        Ok(Component::Source(Box::new(feed)).into())
    }
}
// ANCHOR_END: feed-factory

/// One product of the stock file.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Product {
    sku: String,
    quantity: i64,
    minimum: i64,
    warehouse: String,
}

// ANCHOR: feed-schema
/// The feed's data schema: the `Product` nodes it publishes, with a property
/// for each field of a product in the stock file.
struct ProductSchema;

#[async_trait]
impl SourceSchemaReader for ProductSchema {
    async fn describe_schema(&self) -> anyhow::Result<Option<SourceSchema>> {
        let property = |name: &str, data_type, description: &str| PropertySchema {
            name: name.into(),
            data_type: Some(data_type),
            description: Some(description.into()),
        };
        Ok(Some(SourceSchema {
            nodes: vec![NodeSchema {
                label: "Product".into(),
                properties: vec![
                    property("sku", PropertyType::String, "The stock-keeping unit."),
                    property("quantity", PropertyType::Integer, "Units on hand."),
                    property("minimum", PropertyType::Integer, "Units to keep on hand."),
                    property(
                        "warehouse",
                        PropertyType::String,
                        "The warehouse that holds it.",
                    ),
                ],
            }],
            relations: Vec::new(),
        }))
    }
}
// ANCHOR_END: feed-schema

/// Reads the stock file's products, by SKU, keeping only `warehouse`'s when
/// it is given.
pub(super) async fn read_products(
    path: &str,
    warehouse: Option<&str>,
) -> anyhow::Result<BTreeMap<String, Product>> {
    let text = tokio::fs::read_to_string(path).await?;
    Ok(serde_json::from_str::<Vec<Product>>(&text)?
        .into_iter()
        .filter(|product| warehouse.is_none_or(|warehouse| warehouse == product.warehouse))
        .map(|product| (product.sku.clone(), product))
        .collect())
}

/// The time of a read, in Unix epoch milliseconds: the effective time of the
/// changes the read finds.
pub(super) fn read_time() -> anyhow::Result<u64> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

/// The Product node of `product`, identified by the source `namespace` and
/// its SKU.
pub(super) fn product_element(namespace: &str, product: &Product, time: u64) -> Element {
    let mut properties = ElementPropertyMap::new();
    properties.insert("sku", ElementValue::String(Arc::from(product.sku.as_str())));
    properties.insert("quantity", ElementValue::Integer(product.quantity));
    properties.insert("minimum", ElementValue::Integer(product.minimum));
    properties.insert(
        "warehouse",
        ElementValue::String(Arc::from(product.warehouse.as_str())),
    );
    Element::Node {
        metadata: product_metadata(namespace, &product.sku, time),
        properties,
    }
}

fn product_metadata(namespace: &str, sku: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(namespace, sku),
        labels: Arc::from([Arc::from("Product")]),
        effective_from: time,
    }
}

struct WarehouseFeed {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    /// The products the feed last published, by SKU.
    products: BTreeMap<String, Product>,
    sequence: u64,
    running: bool,
}

// ANCHOR: feed-lifecycle
#[async_trait]
impl PluginComponent for WarehouseFeed {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize);

    async fn start(&mut self, context: &mut StartContext) -> LifecycleResult {
        // A Start cancelled before it runs starts nothing.
        if context.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        // A second start while running is a host error, not a no-op.
        if self.running {
            return Err(anyhow::anyhow!("the warehouse feed is already running").into());
        }
        // A feed built again in a running host continues the numbering its
        // output carried: the graph refuses an output at or below the floor.
        if let Some(floor) = context.output_sequence_floors().get(&PortId::output()) {
            self.sequence = self.sequence.max(*floor);
        }
        self.running = true;
        Ok(())
    }

    // The Host pulls `next`; the feed runs no work of its own to pause.
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }

    // The feed owns nothing outside the graph, so an erasing dispose has
    // nothing to remove.
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}
// ANCHOR_END: feed-lifecycle

// ANCHOR: feed-next
#[async_trait]
impl PluginSource for WarehouseFeed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        anyhow::ensure!(self.running, "the warehouse feed is not running");
        loop {
            let changes = self.read_changes().await?;
            if !changes.is_empty() {
                self.sequence += 1;
                let envelope = GraphChangeCodec::encode_changes(
                    &changes,
                    self.configuration.stream.clone(),
                    self.sequence,
                    None,
                )?;
                return Ok(Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope,
                }));
            }
            let interval = Duration::from_millis(self.configuration.poll_interval_ms);
            tokio::time::sleep(interval).await;
        }
    }

    /// The feed's data schema; reading it does no I/O and never waits for
    /// `next`.
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        Some(Arc::new(ProductSchema))
    }
}
// ANCHOR_END: feed-next

impl WarehouseFeed {
    /// Reads the file and returns the changes since the last read. A file
    /// that cannot be read or parsed leaves the published products as they
    /// are, so saving a half-edited file publishes nothing.
    async fn read_changes(&mut self) -> anyhow::Result<Vec<SourceChange>> {
        let current = match read_products(
            &self.configuration.path,
            self.configuration.warehouse.as_deref(),
        )
        .await
        {
            Ok(products) => products,
            Err(error) => {
                drasi_plugin_sdk::log::warn!("warehouse feed kept its products: {error:#}");
                return Ok(Vec::new());
            }
        };
        // The feed's records carry its component ID, the namespace its
        // snapshot provider serves; the time is when this read happened.
        let namespace = self.descriptor.id().as_str();
        let time = read_time()?;
        let mut changes = Vec::new();
        for (sku, product) in &current {
            match self.products.get(sku) {
                None => changes.push(SourceChange::Insert {
                    element: product_element(namespace, product, time),
                }),
                // The file holds each product's full row, so a changed product
                // replaces the old image.
                Some(previous) if previous != product => changes.push(SourceChange::Replace {
                    element: product_element(namespace, product, time),
                }),
                Some(_) => {}
            }
        }
        for sku in self.products.keys() {
            if !current.contains_key(sku) {
                changes.push(SourceChange::Delete {
                    metadata: product_metadata(namespace, sku, time),
                });
            }
        }
        self.products = current;
        Ok(changes)
    }
}
