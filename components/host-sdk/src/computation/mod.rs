// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Independent native ComputationGraph plugin hosting. The legacy PluginLoader
//! and ordinary ABI 0.19 are unchanged. Try this family first during explicit discovery:
//! no native symbols returns None; any malformed native declaration is an error
//! and must not fall through to legacy registration.
//!
//! Loaded native code is trusted and process-pinned. There is no hot unloading,
//! graph execution manager, or task-local transfer between runtimes. The graph
//! owns scheduling and cancellation of every operation.

mod admission;
mod bootstrap;
mod bootstrap_consumer;
mod bootstrap_coordination;
mod bootstrap_node;
mod component_state;
#[cfg(feature = "test-support")]
pub mod conformance;
mod consumer;
mod consumer_progress;
mod control;
mod factory;
mod identity;
mod input_position;
mod loader;
mod logging;
mod output_follow;
mod output_reads;
mod output_snapshots;
mod processing;
mod progress;
mod providers;
mod proxy;
mod query;
mod source_schema;
mod telemetry;
mod timing;
mod transaction;

pub use bootstrap::{NativeBootstrapFactories, NativeBootstrapFactory, NativeBootstrapProxy};
pub use bootstrap_consumer::NativeBootstrapResource;
pub use bootstrap_coordination::{NativeSourceBootstrapProgress, NativeSourceBootstrapResource};
pub use bootstrap_node::NativeBootstrapNodeFactory;
pub use consumer::{NativeConsumerProxy, NativeConsumerResource};
/// Native computation ABI version this host loads.
pub use drasi_computation_plugin_abi::ABI_VERSION;
pub use drasi_computation_plugin_sdk::bootstrap::BootstrapFactoryMetadata;
pub use drasi_computation_plugin_sdk::configuration::{
    configuration_json_schema, ConfigDetails, ConfigFieldDetails,
};
pub use drasi_computation_plugin_sdk::info::{
    BuildInfo, FactoryPresentation, PluginInfo, Presentation,
};
pub use drasi_computation_plugin_sdk::metadata::{
    Capabilities, ConfigField, ConfigSchema, ConfigType, FactoryMetadata, PluginMetadata,
    ProviderCategory, ProviderFactoryMetadata,
};
pub use drasi_computation_plugin_sdk::providers::{
    IndexProviderRequest, ProviderCreateRequest, ProviderScope,
};
pub use drasi_computation_plugin_sdk::transport::Failure as NativeFailure;
pub use factory::runtime_configuration_schema;
pub use factory::{NativeFactory, NativeServices};
pub use identity::{IdentityResource, MAX_CREDENTIAL_REQUESTS};
pub use loader::{load, try_load, EntryPoints, NativePlugin};
pub(crate) use loader::{try_load_library, try_read_metadata};
pub use logging::set_max_log_level;
pub use output_snapshots::{NativeOutputSnapshotsResource, OutputSelector, OutputSnapshotsService};
pub use processing::NativeProcessingResource;
pub(crate) use providers::classify as classify_provider_error;
pub use providers::{
    category_role, role_category, IndexProviderEntry, ProviderEntry, ProviderFactoryProxy,
    ProviderProxy, ProviderRegistry, SecretStoreResolver, LOG_TARGET as PROVIDER_LOG_TARGET,
    PROVIDER_DEADLINE,
};
pub use proxy::NativeComponentProxy;
pub(crate) use query::select_query_factory;

#[derive(Debug, Clone, serde::Serialize)]
pub struct NativeConsumerFactoryMetadata {
    pub implementation: drasi_lib::computation::v1::ImplementationIdentity,
    pub mode: drasi_computation_plugin_sdk::ConsumerMode,
}

#[cfg(test)]
mod identity_tests;
#[cfg(test)]
mod test_hooks;
#[cfg(test)]
mod tests;
