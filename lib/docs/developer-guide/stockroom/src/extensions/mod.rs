// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stockroom's own plugin: a source, a reaction, a continuous model, a
//! bootstrap provider, a service and a secret store, written against the
//! plugin SDK alone.

#[cfg(all(test, unix))]
mod conformance;
mod feed;
mod notifier;
mod priority;
mod secrets;
mod snapshot;
mod summary;
#[cfg(feature = "persistence")]
mod tracked;

use feed::WarehouseFeedFactory;
use notifier::ReorderNotifierFactory;
use priority::ReorderPriorityFactory;
use secrets::SecretsFileFactory;
use snapshot::WarehouseSnapshotFactory;
use summary::ReorderSummaryFactory;

// ANCHOR: plugin-definition
/// The plugin's definition: its identity, its factories, the record schemas
/// they use, its bootstrap provider and its secret store.
pub(crate) fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    use std::sync::Arc;
    let factories: Vec<Arc<dyn drasi_plugin_sdk::Factory>> = vec![
        Arc::new(WarehouseFeedFactory),
        Arc::new(ReorderNotifierFactory),
        Arc::new(ReorderPriorityFactory),
        Arc::new(ReorderSummaryFactory),
        #[cfg(feature = "persistence")]
        Arc::new(tracked::TrackedNotifierFactory),
    ];
    drasi_plugin_sdk::PluginDefinition::new_with_bootstrap(
        "stockroom-plugins",
        env!("CARGO_PKG_VERSION"),
        factories,
        vec![Arc::new(WarehouseSnapshotFactory)],
        vec![drasi_plugin_sdk::contracts::GraphChangeCodec::schema()],
    )?
    .with_providers(vec![drasi_plugin_sdk::ProviderFactory::SecretStore(
        Arc::new(SecretsFileFactory),
    )])
}
// ANCHOR_END: plugin-definition
