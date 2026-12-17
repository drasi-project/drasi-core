// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.state-store/ledger`: Stockroom's state store. State stores
//! are linked into the host, never loaded from a library.

use super::*;
use drasi_core::graph::{StateStore, StorageDurability};
use drasi_plugin_sdk::contracts::{Capability, Claim, ConfigurationRefusal, KindCapabilities};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    PluginDefinition, ProviderFactory, ProviderFactoryMetadata, ResourceRole, StateStoreFactory,
    StateStoreRequest,
};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use std::path::{Component, Path};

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
            "The store's directory, relative to the host's storage directory; `..` is refused.",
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

    /// Pure: the rules the schema cannot express.
    fn validate(&self, request: &StateStoreRequest) -> anyhow::Result<()> {
        path(&request.request.configuration).map(|_| ())
    }

    /// A store's committed data survives a process restart, so it provides
    /// `persistence`.
    fn durability(&self, configuration: &serde_json::Value) -> anyhow::Result<StorageDurability> {
        path(configuration)?;
        Ok(StorageDurability::LOCAL_PROCESS_RESTART)
    }

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let path = path(&request.request.configuration)?;
        // With a storage directory, every store stays inside it. A temporary
        // store, whose directory DrasiLib fills, gets none.
        let directory = match &request.storage_root {
            Some(root) => {
                ConfigurationRefusal::ensure(
                    path.is_relative(),
                    "path",
                    "path must be relative to the host's storage directory",
                )?;
                root.join(path)
            }
            None => path.to_path_buf(),
        };
        Ok(Arc::new(RocksDbGraphStateStore::new(
            directory,
            RocksIndexOptions::new(false, false, self.budget.clone()),
        )))
    }
}

/// The store's directory: not empty, and never outside its parent.
fn path(configuration: &serde_json::Value) -> anyhow::Result<&Path> {
    let path = Path::new(configuration["path"].as_str().unwrap_or_default());
    ConfigurationRefusal::ensure(
        !path.as_os_str().is_empty(),
        "path",
        "path must not be empty",
    )?;
    ConfigurationRefusal::ensure(
        !path.components().any(|part| part == Component::ParentDir),
        "path",
        "path must not contain `..`",
    )?;
    Ok(path)
}

pub(crate) fn ledger_plugin(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        "stockroom-state-stores",
        "0.1.0",
        vec![ProviderFactory::StateStore(Arc::new(LedgerStateStoreFactory { budget }))],
    )
}
// ANCHOR_END: state-store-factory

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::testing::{StateStoreCase, StateStoreConformance};
    use serde_json::json;

    // ANCHOR: ledger-conformance
    /// The ledger's declaration, refusals and location rules, and its
    /// stores' bundles, reopening and inventory, under a root the test owns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ledger_passes_the_state_store_scenarios() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let factory = LedgerStateStoreFactory {
            budget: RocksDbMemoryBudget::default(),
        };
        let suite = StateStoreConformance::new(&factory, root.path());
        let ledger = json!({"path": "ledger"});
        suite
            .declaration(&[StateStoreCase {
                configuration: ledger.clone(),
                durability: StorageDurability::LOCAL_PROCESS_RESTART,
            }])
            .await?;
        suite.refusals(&[(json!({"path": ""}), "path"), (json!({"path": "../ledger"}), "path")])?;
        suite.location_rules(&ledger).await?;
        suite.temporary(&ledger).await?;
        suite.bundles(&ledger).await?;
        suite.reopen(&ledger).await?;
        suite.inventory(&ledger).await
    }
    // ANCHOR_END: ledger-conformance
}
