// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom/ledger-indexes`: Stockroom's index provider. Index providers
//! are linked into the host, never loaded from a library.

use super::*;
use drasi_core::graph::IndexProvider;
use drasi_index_rocksdb::{
    provider::RocksDbGraphIndexProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_plugin_sdk::contracts::{Capability, Claim, ConfigurationRefusal, KindCapabilities};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    IndexProviderFactory, IndexProviderRequest, PluginDefinition, ProviderCategory,
    ProviderFactory, ProviderFactoryMetadata,
};

// ANCHOR: index-provider-factory
/// `stockroom/ledger-indexes`: RocksDB stores under the host's storage
/// directory, sharing one memory budget.
struct LedgerIndexesFactory {
    budget: RocksDbMemoryBudget,
}

#[async_trait]
impl IndexProviderFactory for LedgerIndexesFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        let path = Field::new(
            "path",
            ValueType::String,
            true,
            "The store's directory, relative to the host's storage directory.",
        )
        // DrasiLib fills it for a `temporary` store.
        .location();
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation("stockroom/ledger-indexes"),
            ProviderCategory::Index,
            1,
            &Schema::new([path]),
        )
        .with_kind_capabilities(
            KindCapabilities::new()
                .with_may_provide(Claim::component(Capability::Persistence))
                .with_may_require(Claim::component(Capability::TemporaryStorage)),
        )
    }

    /// A store's committed data survives a process restart.
    fn declare(&self, configuration: &serde_json::Value) -> anyhow::Result<Vec<Claim>> {
        ConfigurationRefusal::ensure(
            configuration["path"]
                .as_str()
                .is_some_and(|path| !path.is_empty()),
            "path",
            "path must not be empty",
        )?;
        Ok(vec![Claim::component(Capability::Persistence)])
    }

    async fn create(
        &self,
        request: &IndexProviderRequest,
    ) -> anyhow::Result<Arc<dyn IndexProvider>> {
        let path = request.request.configuration["path"]
            .as_str()
            .context("path")?;
        let root = request.storage_root.clone().unwrap_or_default();
        Ok(Arc::new(RocksDbGraphIndexProvider::new(
            root.join(path),
            RocksIndexOptions::new(false, false, self.budget.clone()),
        )))
    }
}

pub(crate) fn ledger_plugin(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        "stockroom-indexes",
        "0.1.0",
        vec![ProviderFactory::Indexes(Arc::new(LedgerIndexesFactory { budget }))],
    )
}
// ANCHOR_END: index-provider-factory
