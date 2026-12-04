// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plugin hosting. A library without the plugin entry points is not a plugin
//! (`try_load` returns `None`); any malformed declaration is an error.
//!
//! Loaded native code is trusted and process-pinned. There is no hot unloading,
//! graph execution manager, or task-local transfer between runtimes. The graph
//! owns scheduling and cancellation of every operation.

mod bootstrap;
#[cfg(feature = "test-support")]
pub mod conformance;
mod factory;
mod library;
mod output;
mod processing;
mod proxy;
mod services;
mod telemetry;

pub use bootstrap::consumer::PluginBootstrapResource;
pub use bootstrap::coordination::{PluginSourceBootstrapProgress, PluginSourceBootstrapResource};
pub use bootstrap::node::PluginBootstrapNodeFactory;
pub use bootstrap::{PluginBootstrapFactories, PluginBootstrapFactory, PluginBootstrapProxy};
/// Plugin ABI version this host loads.
pub use drasi_plugin_abi::ABI_VERSION;
pub use drasi_plugin_sdk::config;
pub use drasi_plugin_sdk::{
    BootstrapFactoryMetadata, BuildInfo, Capabilities, FactoryMetadata, FactoryPresentation,
    IndexProviderRequest, PluginInfo, PluginMetadata, Presentation, ProviderCategory,
    ProviderCreateRequest, ProviderFactoryMetadata, ProviderScope,
};
pub(crate) use factory::query::select_query_factory;
pub use factory::runtime_configuration_schema;
pub use factory::{PluginComponentFactory, PluginServices};
pub use library::{load, try_load, EntryPoints, PluginLibrary};
pub(crate) use library::{try_load_library, try_read_metadata};
pub use output::snapshots::{
    OutputSelector, OutputSnapshotsService, PluginOutputSnapshotsResource,
};
pub use processing::PluginProcessingResource;
pub use proxy::delivery_reaction::PluginDeliveryReactionProxy;
pub use proxy::PluginComponentProxy;
pub use services::identity::{IdentityResource, MAX_CREDENTIAL_REQUESTS};
pub(crate) use services::providers::classify as classify_provider_error;
pub use services::providers::{
    category_role, role_category, IndexProviderEntry, ProviderEntry, ProviderFactoryProxy,
    ProviderProxy, ProviderRegistry, SecretStoreResolver, LOG_TARGET as PROVIDER_LOG_TARGET,
    PROVIDER_DEADLINE,
};
pub use telemetry::logging::set_max_log_level;

#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginDeliveryReactionFactoryMetadata {
    pub implementation: drasi_lib::graph::ImplementationIdentity,
    pub mode: drasi_plugin_sdk::DeliveryReactionMode,
}

#[cfg(test)]
mod test_hooks;
#[cfg(test)]
mod tests;
