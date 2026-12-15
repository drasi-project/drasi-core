// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.bootstrap-provider/warehouse-snapshot`: a bootstrap provider that reads the
//! warehouse's stock file once and serves its products as the starting state
//! of the source it is connected to.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    BootstrapSnapshot, ComponentId, ConfigurationRefusal, GraphChangeCodec,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ElementNamespace, HostSourceProgress,
    PluginBootstrapProvider, QuiescentBootstrapProvider, ServedSource, SubscriberScope,
};
use serde::Deserialize;

const WAREHOUSE_SNAPSHOT: &str = "stockroom.bootstrap-provider/warehouse-snapshot";

// ANCHOR: snapshot-configuration
/// Both settings decide the starting state a subscriber gets, so both are
/// state settings.
fn schema() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::config::{Field, Schema, ValueType::*};
    Schema::new([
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
            "Serve only this warehouse's products.",
        )
        .default_description("Every warehouse."),
    ])
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    path: String,
    #[serde(default)]
    warehouse: Option<String>,
}

impl Configuration {
    fn parse(value: &serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value.clone())?;
        ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "path must not be empty",
        )?;
        Ok(configuration)
    }
}
// ANCHOR_END: snapshot-configuration

// ANCHOR: snapshot-factory
pub(crate) struct WarehouseSnapshotFactory;

impl BootstrapFactory for WarehouseSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata::new(WAREHOUSE_SNAPSHOT, &schema())
    }

    /// Records only, no handover position, in the namespace of the source
    /// the provider is connected to.
    fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<BootstrapOutputDescription> {
        Configuration::parse(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }

    /// One provider per session, for the subscriber that asked.
    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> anyhow::Result<PluginBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "the warehouse snapshot keeps no source position"
        );
        let configuration = Configuration::parse(&request.configuration)?;
        Ok(PluginBootstrapProvider::Quiescent(std::sync::Arc::new(
            WarehouseSnapshot {
                subscriber: SubscriberScope::of_request(request, WAREHOUSE_SNAPSHOT)?,
                served: session.served()?.clone(),
                products: session.selects("Product"),
                configuration,
            },
        )))
    }
}
// ANCHOR_END: snapshot-factory

struct WarehouseSnapshot {
    subscriber: SubscriberScope,
    served: ServedSource,
    /// Whether the subscriber reads Product nodes at all.
    products: bool,
    configuration: Configuration,
}

// ANCHOR: snapshot-provider
#[async_trait]
impl QuiescentBootstrapProvider for WarehouseSnapshot {
    fn validate_subscriber_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> anyhow::Result<()> {
        self.subscriber
            .validate(instance_id, graph_id, component_id, WAREHOUSE_SNAPSHOT)
    }

    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        let products = if self.products {
            super::feed::read_products(
                &self.configuration.path,
                self.configuration.warehouse.as_deref(),
            )
            .await?
        } else {
            Default::default()
        };
        // Each product as the feed identifies it: the served source's ID and
        // the SKU, on the source's output stream.
        let namespace = self.served.source.as_str();
        let time = super::feed::read_time()?;
        let envelopes = products
            .values()
            .zip(1..)
            .map(|(product, sequence)| {
                let element = super::feed::product_element(namespace, product, time);
                Ok(GraphChangeCodec::encode_change(
                    SourceChange::Insert { element },
                    self.served.stream.clone(),
                    sequence,
                    None,
                )?)
            })
            .collect::<Vec<anyhow::Result<_>>>();
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(envelopes)),
            watermarks: Vec::new(),
        })
    }

    /// The snapshot is read before it is served, so nothing is left running.
    async fn stop(&self) -> anyhow::Result<()> {
        Ok(())
    }
}
// ANCHOR_END: snapshot-provider
