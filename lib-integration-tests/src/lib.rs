// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{Arc, OnceLock};

use drasi_lib::graph::{ComponentFactory, FactoryRegistry};

fn query_plugin() -> &'static Arc<drasi_host_sdk::plugins::PluginLibrary> {
    static PLUGIN: OnceLock<Arc<drasi_host_sdk::plugins::PluginLibrary>> = OnceLock::new();
    PLUGIN.get_or_init(|| {
        drasi_host_sdk::plugins::PluginLibrary::from_definition(
            drasi_transformer_query::plugin().expect("query definition"),
        )
        .expect("query ABI")
    })
}

pub fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| query_plugin().query_factory().expect("query factory"))
        .clone()
}

/// The standard kinds plus the query plugin's kinds.
pub fn query_registry() -> FactoryRegistry {
    let mut registry = FactoryRegistry::standard();
    query_plugin()
        .register_factories(&mut registry)
        .expect("query plugin factories");
    registry
}

/// A builder for an instance seeded from the graph definition `yaml`, whose
/// queries are `drasi.query/indexed` transformers; the host's resolver
/// resolves the definition's resource entries.
pub fn definition_builder(yaml: &str) -> drasi_lib::DrasiLibBuilder {
    drasi_lib::DrasiLib::builder()
        .with_component_factories(query_registry())
        .with_management_resources(Arc::new(
            drasi_host_sdk::management::HostManagementResources::new(
                &drasi_host_sdk::PluginRegistry::new(),
                Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
            )
            .expect("host resources"),
        ))
        .with_definition_yaml(yaml)
}

pub fn query_builder() -> drasi_lib::DrasiLibBuilder {
    // Integration fixtures deliberately assemble preconstructed components with fixed IDs.
    drasi_lib::DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_factory())
}

/// A RocksDB index provider at `path`: the provider the `drasi.rocksdb/indexes`
/// plugin factory creates.
pub fn rocksdb_indexes(
    path: impl Into<std::path::PathBuf>,
) -> Arc<drasi_index_rocksdb::provider::RocksDbGraphIndexProvider> {
    Arc::new(
        drasi_index_rocksdb::provider::RocksDbGraphIndexProvider::new(
            path,
            drasi_index_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
        ),
    )
}

/// A RocksDB index provider under `root`, constructed as a host does: from
/// the `drasi.rocksdb/indexes` provider plugin, through the Host SDK.
pub async fn rocksdb_provider_instance(
    root: impl Into<std::path::PathBuf>,
) -> anyhow::Result<Arc<dyn drasi_core::graph::IndexProvider>> {
    let mut registry = drasi_host_sdk::PluginRegistry::new();
    registry.register_plugin(drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_index_rocksdb::provider::plugin()?,
    )?)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &registry,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(root)
    .with_provider_instance(
        "indexes",
        drasi_host_sdk::management::ProviderSelector::new(
            drasi_index_rocksdb::provider::ROCKSDB_INDEXES,
            drasi_index_rocksdb::provider::CONFIGURATION_VERSION,
        ),
    )
    .await?;
    resources
        .index_provider("indexes")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("the RocksDB provider instance is not an index provider"))
}

/// The resource handle binding `provider` as a graph's index backend.
pub fn index_resource(
    provider: Arc<dyn drasi_core::graph::IndexProvider>,
) -> drasi_lib::graph::ResourceHandle {
    drasi_lib::graph::QueryIndexProviderResource::handle(
        drasi_lib::graph::ResourceRole::IndexBackend,
        provider.clone(),
    )
    .with_shared_identity(provider)
}
