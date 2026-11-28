// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{Arc, OnceLock};

use drasi_lib::computation::v1::ComponentFactory;

pub fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| {
            let plugin = drasi_host_sdk::computation::NativePlugin::from_definition(
                drasi_computation_transformer_query::plugin().expect("native query definition"),
            )
            .expect("native query ABI");
            plugin
                .factories()
                .iter()
                .find(|factory| {
                    factory.metadata().implementation.name.as_ref() == "drasi.query/indexed"
                })
                .expect("native indexed query factory")
                .query_authoring_factory()
                .expect("native query authoring")
        })
        .clone()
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
) -> Arc<drasi_index_rocksdb::computation::RocksDbComputationProvider> {
    Arc::new(
        drasi_index_rocksdb::computation::RocksDbComputationProvider::new(
            path,
            drasi_index_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
        ),
    )
}

/// A RocksDB index provider under `root`, constructed as a host does: from
/// the `drasi.rocksdb/indexes` provider plugin, through the Host SDK.
pub async fn rocksdb_provider_instance(
    root: impl Into<std::path::PathBuf>,
) -> anyhow::Result<Arc<dyn drasi_core::computation::ComputationIndexProvider>> {
    let mut registry = drasi_host_sdk::PluginRegistry::new();
    registry.register_computation_plugin(
        drasi_host_sdk::computation::NativePlugin::from_definition(
            drasi_index_rocksdb::computation::plugin()?,
        )?,
    )?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &registry,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(root)
    .with_provider_instance(
        "indexes",
        drasi_host_sdk::management::ProviderSelector::new(
            drasi_index_rocksdb::computation::ROCKSDB_INDEXES,
            drasi_index_rocksdb::computation::CONFIGURATION_VERSION,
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
    provider: Arc<dyn drasi_core::computation::ComputationIndexProvider>,
) -> drasi_lib::computation::v1::ResourceHandle {
    drasi_lib::computation::v1::QueryIndexProviderResource::handle(
        drasi_lib::computation::v1::ResourceRole::IndexBackend,
        provider.clone(),
    )
    .with_shared_identity(provider)
}
