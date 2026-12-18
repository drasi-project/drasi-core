// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The in-process `drasi.state-store/rocksdb` provider factory.

use std::{
    path::{Component, PathBuf},
    sync::{Arc, OnceLock},
};

use async_trait::async_trait;
use drasi_contracts::{Capability, Claim, ConfigurationRefusal, KindCapabilities};
use drasi_core::graph::{StateStore, StorageDurability};
use drasi_plugin_sdk::{
    PluginDefinition, ProviderFactory, ProviderFactoryMetadata, ResourceRole, StateStoreFactory,
    StateStoreRequest,
};
use serde_json::Value;

use super::{config, RocksDbGraphStateStore};
use crate::{RocksDbMemoryBudget, RocksIndexOptions};

/// The provider kind.
pub const ROCKSDB_KIND: &str = "drasi.state-store/rocksdb";
/// The configuration version the factory accepts.
pub const CONFIGURATION_VERSION: u32 = 1;

/// The static-only plugin publishing [`RocksDbStateStoreFactory`] with a default
/// shared memory budget, created when the first provider is.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    plugin_definition(RocksDbStateStoreFactory::default())
}

/// The static-only plugin whose providers share `budget` unless a
/// configuration sets its own `memoryBudgetBytes`.
pub fn plugin_with(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    plugin_definition(RocksDbStateStoreFactory::new(budget))
}

fn plugin_definition(factory: RocksDbStateStoreFactory) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        vec![ProviderFactory::StateStore(Arc::new(factory))],
    )
}

/// A store provides both storage services, `indexedState` and
/// `keyValueState`. It keeps its data across a process restart, so it
/// provides `persistence`; a `temporary` one is removed at shutdown, so it
/// provides no `persistence` and requires the instance's temporary directory.
fn kind_capabilities() -> KindCapabilities {
    KindCapabilities::state_store().with_may_require(Claim::component(Capability::TemporaryStorage))
}

/// Creates [`RocksDbGraphStateStore`]s. Providers without their own
/// `memoryBudgetBytes` share the factory's budget.
#[derive(Default)]
pub struct RocksDbStateStoreFactory {
    budget: OnceLock<RocksDbMemoryBudget>,
}

impl RocksDbStateStoreFactory {
    /// Creates a factory whose providers share `budget` unless a configuration
    /// sets its own `memoryBudgetBytes`.
    pub fn new(budget: RocksDbMemoryBudget) -> Self {
        Self {
            budget: OnceLock::from(budget),
        }
    }
}

#[async_trait]
impl StateStoreFactory for RocksDbStateStoreFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(ROCKSDB_KIND),
            ResourceRole::StateStore,
            CONFIGURATION_VERSION,
            &config::definition(),
        )
        .with_kind_capabilities(kind_capabilities())
    }

    fn validate(&self, request: &StateStoreRequest) -> anyhow::Result<()> {
        config::RocksDbStateStoreConfig::parse(&request.request.configuration).map(|_| ())
    }

    /// A RocksDB store keeps its data in its directory across a process
    /// restart (a temporary one is removed at shutdown, which DrasiLib knows
    /// from the store's `temporary`).
    fn durability(&self, configuration: &Value) -> anyhow::Result<StorageDurability> {
        config::RocksDbStateStoreConfig::parse(configuration)?;
        Ok(StorageDurability::LOCAL_PROCESS_RESTART)
    }

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let config::RocksDbStateStoreConfig {
            path,
            enable_archive,
            direct_io,
            sync_writes,
            memory_budget_bytes,
        } = config::RocksDbStateStoreConfig::parse(&request.request.configuration)?;
        let path = match &request.storage_root {
            Some(root) => {
                ConfigurationRefusal::ensure(
                    path.is_relative(),
                    "path",
                    "RocksDB index 'path' must be relative to the host's storage directory",
                )?;
                // `root/.` cannot be created while `root` is missing.
                root.join(
                    path.components()
                        .filter(|component| !matches!(component, Component::CurDir))
                        .collect::<PathBuf>(),
                )
            }
            None => path,
        };
        let budget = match memory_budget_bytes {
            Some(bytes) => RocksDbMemoryBudget::from_total_budget_bytes(bytes)?,
            None => self
                .budget
                .get_or_init(RocksDbMemoryBudget::default)
                .clone(),
        };
        Ok(Arc::new(RocksDbGraphStateStore::new(
            path,
            RocksIndexOptions::new(enable_archive, direct_io, budget).with_sync_writes(sync_writes),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{FingerprintChange, InstanceClaims};
    use drasi_plugin_sdk::{ProviderCreateRequest, ProviderScope};
    use serde_json::json;

    fn request(configuration: Value, root: Option<PathBuf>) -> StateStoreRequest {
        StateStoreRequest {
            request: ProviderCreateRequest {
                implementation: drasi_plugin_sdk::implementation(ROCKSDB_KIND),
                configuration_version: CONFIGURATION_VERSION,
                configuration,
                scope: ProviderScope {
                    instance: "instance".into(),
                    graph: None,
                    resource: "indexes".into(),
                },
            },
            storage_root: root,
        }
    }

    fn factory() -> anyhow::Result<(ProviderFactoryMetadata, Arc<dyn StateStoreFactory>)> {
        let mut definition = plugin()?;
        let mut providers = definition.split_state_stores();
        assert_eq!(providers.len(), 1);
        Ok(providers.remove(0))
    }

    #[test]
    fn the_kind_may_provide_persistence_and_may_require_a_temporary_directory() -> anyhow::Result<()>
    {
        let (metadata, _) = factory()?;
        assert_eq!(metadata.role, ResourceRole::StateStore);
        // With the laws of the set applied at load: what persists is keyed
        // by its owners' IDs, so it may require stable component IDs.
        assert_eq!(
            metadata.kind_capabilities,
            KindCapabilities::state_store()
                .with_may_require(Claim::component(Capability::StableComponentIds))
                .with_may_require(Claim::component(Capability::TemporaryStorage))
        );
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())?;
        Ok(())
    }

    /// Every provider survives a process restart, with or without synced
    /// writes, so `declare` gives `persistence` for every configuration and
    /// the built store's durability agrees (a `temporary` store provides
    /// none: DrasiLib drops the claim).
    #[tokio::test]
    async fn every_configuration_declares_persistence() -> anyhow::Result<()> {
        let (metadata, factory) = factory()?;
        let directory = tempfile::tempdir()?;
        for (configuration, durability) in [
            (
                json!({"path": "data", "enableArchive": true}),
                drasi_core::graph::StorageDurability::LOCAL_PROCESS_RESTART,
            ),
            (
                json!({"path": "synced", "syncWrites": true}),
                drasi_core::graph::StorageDurability::LOCAL_PROCESS_RESTART,
            ),
            (
                json!({"memoryBudgetBytes": 8 * 1024 * 1024, "directIo": true}),
                drasi_core::graph::StorageDurability::LOCAL_PROCESS_RESTART,
            ),
        ] {
            let claims = factory.declare(&configuration)?;
            assert_eq!(
                claims,
                vec![
                    Claim::component(Capability::Persistence),
                    Claim::component(Capability::IndexedState),
                    Claim::component(Capability::KeyValueState),
                ],
                "{configuration}"
            );
            let provider = factory
                .create(&request(
                    configuration.clone(),
                    Some(directory.path().into()),
                ))
                .await?;
            assert_eq!(provider.durability(), durability, "{configuration}");
            assert_eq!(
                drasi_contracts::state_store_claims(provider.durability()),
                claims,
                "{configuration}"
            );
            metadata.kind_capabilities.admits(
                &InstanceClaims {
                    provides: claims,
                    requires: Vec::new(),
                },
                &metadata.kind_sites(),
            )?;
        }
        Ok(())
    }

    /// The location and the archive decide the data kept (`state`); the
    /// I/O mode, memory budget and write syncing only how it is kept
    /// (`runtime`).
    #[test]
    fn fingerprints_follow_what_each_setting_changes() -> anyhow::Result<()> {
        let (metadata, _) = factory()?;
        let base = json!({
            "path": "data",
            "enableArchive": false,
            "directIo": false,
            "memoryBudgetBytes": 8 * 1024 * 1024,
            "syncWrites": false,
        });
        let before = metadata.fingerprints(&base, &[]);
        assert_eq!(metadata.fingerprints(&base, &[]), before);
        for (field, value, expected) in [
            ("path", json!("other"), FingerprintChange::State),
            ("enableArchive", json!(true), FingerprintChange::State),
            ("directIo", json!(true), FingerprintChange::Runtime),
            (
                "memoryBudgetBytes",
                json!(16 * 1024 * 1024),
                FingerprintChange::Runtime,
            ),
            ("syncWrites", json!(true), FingerprintChange::Runtime),
        ] {
            let mut changed = base.clone();
            changed[field] = value;
            assert_eq!(
                metadata.fingerprints(&changed, &[]).change_from(&before),
                expected,
                "{field}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn refusals_name_the_path() -> anyhow::Result<()> {
        let (_, factory) = factory()?;
        let directory = tempfile::tempdir()?;
        for invalid in [json!({"path": "../escape"}), json!({"path": " "})] {
            for error in [
                factory
                    .validate(&request(invalid.clone(), None))
                    .unwrap_err(),
                factory.declare(&invalid).unwrap_err(),
            ] {
                assert_eq!(
                    ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
                    Some("path"),
                    "{invalid}"
                );
            }
        }
        let error = factory
            .create(&request(
                json!({"path": directory.path()}),
                Some(directory.path().into()),
            ))
            .await
            .err()
            .unwrap();
        assert_eq!(
            ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
            Some("path")
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_default_path_is_the_storage_directory_itself() -> anyhow::Result<()> {
        let (_, factory) = factory()?;
        let directory = tempfile::tempdir()?;
        // The default path is the host's storage directory itself, which
        // need not exist yet.
        let root = directory.path().join("missing").join("indexes");
        let provider = factory
            .create(&request(json!({}), Some(root.clone())))
            .await?;
        provider
            .create_indexes("graph", &drasi_core::ComponentId::generate())
            .await?;
        assert!(root.is_dir());
        assert!(factory
            .create(&request(
                json!({"memoryBudgetBytes": 8 * 1024 * 1024}),
                None
            ))
            .await
            .is_ok());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn conformance() -> anyhow::Result<()> {
        use drasi_plugin_sdk::testing::{StateStoreCase, StateStoreConformance};
        let (_, factory) = factory()?;
        let root = tempfile::tempdir()?;
        let suite = StateStoreConformance::new(factory.as_ref(), root.path());
        let base = json!({"path": "data"});
        suite
            .declaration(&[
                StateStoreCase {
                    configuration: base.clone(),
                    durability: StorageDurability::LOCAL_PROCESS_RESTART,
                },
                StateStoreCase {
                    configuration: json!({"path": "synced", "syncWrites": true}),
                    durability: StorageDurability::LOCAL_PROCESS_RESTART,
                },
            ])
            .await?;
        suite.refusals(&[
            (json!({"path": "../escape"}), "path"),
            (json!({"path": " "}), "path"),
        ])?;
        suite.location_rules(&base).await?;
        suite.temporary(&base).await?;
        suite.bundles(&base).await?;
        suite.reopen(&base).await?;
        suite.inventory(&base).await
    }
}
