// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stockroom's own plugin: a source, reactions, continuous models, a
//! bootstrap provider, a service, a secret store and an identity provider,
//! written against the plugin SDK alone.

#[cfg(all(test, unix))]
mod conformance;
mod feed;
mod identity;
mod notifier;
mod priority;
mod reorder_list;
mod secrets;
// The settings structs of the plugin's kinds, generated from their schemas,
// for programs that write components in Rust. The library exports them;
// Stockroom's lessons are definitions, so only its tests use them.
#[allow(dead_code)]
pub mod settings;
mod snapshot;
mod stored_priority;
mod summary;
#[cfg(feature = "persistence")]
mod tracked;

use feed::WarehouseFeedFactory;
use notifier::ReorderNotifierFactory;
use priority::ReorderPriorityFactory;
use reorder_list::ReorderListFactory;
use secrets::SecretsFileFactory;
use snapshot::WarehouseSnapshotFactory;
use stored_priority::StoredPriorityFactory;
use summary::ReorderSummaryServiceFactory;

// ANCHOR: plugin-definition
/// The plugin's definition: its identity, its factories, the record schemas
/// they use, its bootstrap provider, its secret store and its identity
/// provider.
pub(crate) fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    use std::sync::Arc;
    let factories: Vec<Arc<dyn drasi_plugin_sdk::Factory>> = vec![
        Arc::new(WarehouseFeedFactory),
        Arc::new(ReorderNotifierFactory),
        Arc::new(ReorderPriorityFactory),
        Arc::new(StoredPriorityFactory),
        Arc::new(ReorderSummaryServiceFactory),
        Arc::new(ReorderListFactory),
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
    .with_providers(vec![
        drasi_plugin_sdk::ProviderFactory::SecretStore(Arc::new(SecretsFileFactory)),
        drasi_plugin_sdk::ProviderFactory::IdentityProvider(Arc::new(
            identity::WarehouseIdentityFactory,
        )),
    ])
}
// ANCHOR_END: plugin-definition
