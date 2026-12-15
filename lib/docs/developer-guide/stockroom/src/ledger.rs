// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.state-store/ledger`: Stockroom's state store. State stores
//! are linked into the host, never loaded from a library.

use super::*;
use drasi_core::graph::StateStore;
use drasi_plugin_sdk::contracts::{Capability, Claim, ConfigurationRefusal, KindCapabilities};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    PluginDefinition, ProviderFactory, ProviderFactoryMetadata, ResourceRole, StateStoreFactory,
    StateStoreRequest,
};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};

// ANCHOR: state-store-factory
/// `stockroom.state-store/ledger`: RocksDB stores under the host's storage
/// directory, sharing one memory budget.
struct LedgerStateStoreFactory {
    budget: RocksDbMemoryBudget,
}

#[async_trait]
impl StateStoreFactory for LedgerStateStoreFactory {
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
            drasi_plugin_sdk::implementation("stockroom.state-store/ledger"),
            ResourceRole::StateStore,
            1,
            &Schema::new([path]),
        )
        .with_kind_capabilities(
            KindCapabilities::state_store()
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

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let path = request.request.configuration["path"]
            .as_str()
            .context("path")?;
        let root = request.storage_root.clone().unwrap_or_default();
        Ok(Arc::new(RocksDbGraphStateStore::new(
            root.join(path),
            RocksIndexOptions::new(false, false, self.budget.clone()),
        )))
    }
}

pub(crate) fn ledger_plugin(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        "stockroom-state-stores",
        "0.1.0",
        vec![ProviderFactory::StateStore(Arc::new(LedgerStateStoreFactory { budget }))],
    )
}
// ANCHOR_END: state-store-factory
