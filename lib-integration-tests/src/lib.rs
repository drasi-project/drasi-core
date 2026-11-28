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
