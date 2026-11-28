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

//! The in-process `drasi.rocksdb/indexes` provider factory.

use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
};

use async_trait::async_trait;
use drasi_computation_contracts::ImplementationIdentity;
use drasi_computation_plugin_sdk::{
    ConfigDefinition, ConfigOption, ConfigType, IndexProviderFactory, IndexProviderRequest,
    PluginDefinition, ProviderCategory, ProviderFactory, ProviderFactoryMetadata,
};
use drasi_core::computation::ComputationIndexProvider;
use serde_json::Value;

use super::RocksDbComputationProvider;
use crate::{RocksDbMemoryBudget, RocksIndexOptions};

/// The provider kind.
pub const ROCKSDB_INDEXES: &str = "drasi.rocksdb/indexes";
pub const CONFIGURATION_VERSION: u32 = 1;

/// The static-only plugin publishing [`RocksDbIndexFactory`] with a default
/// shared memory budget, created when the first provider is.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    plugin_definition(RocksDbIndexFactory::default())
}

/// The static-only plugin whose providers share `budget` unless a
/// configuration sets its own `memoryBudgetBytes`.
pub fn plugin_with(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    plugin_definition(RocksDbIndexFactory::new(budget))
}

fn plugin_definition(factory: RocksDbIndexFactory) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        vec![ProviderFactory::Indexes(Arc::new(factory))],
    )
}

fn configuration() -> anyhow::Result<ConfigDefinition> {
    ConfigDefinition::try_new([
        ConfigOption::new(
            "path",
            ConfigType::String,
            false,
            "Directory of the RocksDB databases, relative to the host's storage directory for \
             this provider. Parent-directory components are refused.",
        )
        .default(Value::from(".")),
        ConfigOption::new(
            "enableArchive",
            ConfigType::Boolean,
            false,
            "Keep the archive index for point-in-time queries.",
        )
        .default(Value::from(false)),
        ConfigOption::new(
            "directIo",
            ConfigType::Boolean,
            false,
            "Use direct I/O for reads and flushes (recommended for SSDs).",
        )
        .default(Value::from(false)),
        ConfigOption::new(
            "memoryBudgetBytes",
            ConfigType::Integer,
            false,
            "Combined capacity for cached blocks and memtable reservations of this provider, in \
             bytes; half becomes the memtable budget.",
        )
        .default_description("the host's shared RocksDB memory budget")
        .minimum(1024 * 1024),
        ConfigOption::new(
            "syncWrites",
            ConfigType::Boolean,
            false,
            "Sync the write-ahead log before each commit returns, so acknowledged data survives \
             an operating-system crash or power loss. The provider then declares power-loss \
             durability; without it, only process restarts.",
        )
        .default(Value::from(false)),
    ])
}

/// Creates [`RocksDbComputationProvider`]s. Providers without their own
/// `memoryBudgetBytes` share the factory's budget.
#[derive(Default)]
pub struct RocksDbIndexFactory {
    budget: OnceLock<RocksDbMemoryBudget>,
}

impl RocksDbIndexFactory {
    pub fn new(budget: RocksDbMemoryBudget) -> Self {
        Self {
            budget: OnceLock::from(budget),
        }
    }
}

struct Settings {
    path: PathBuf,
    archive: bool,
    direct_io: bool,
    sync_writes: bool,
    budget: Option<usize>,
}

fn settings(configuration: &Value) -> anyhow::Result<Settings> {
    let path = configuration
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or(".");
    anyhow::ensure!(
        !path.trim().is_empty(),
        "RocksDB index 'path' must not be empty"
    );
    anyhow::ensure!(
        !Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir)),
        "RocksDB index 'path' must not contain parent directory ('..') components"
    );
    let flag = |key: &str| {
        configuration
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let budget = configuration
        .get("memoryBudgetBytes")
        .and_then(Value::as_u64)
        .map(usize::try_from)
        .transpose()?;
    Ok(Settings {
        path: PathBuf::from(path),
        archive: flag("enableArchive"),
        direct_io: flag("directIo"),
        sync_writes: flag("syncWrites"),
        budget,
    })
}

#[async_trait]
impl IndexProviderFactory for RocksDbIndexFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new(ROCKSDB_INDEXES, "1")
                .expect("valid RocksDB index provider identity"),
            ProviderCategory::Indexes,
            CONFIGURATION_VERSION,
            &configuration().expect("valid RocksDB index configuration"),
        )
    }

    fn validate(&self, request: &IndexProviderRequest) -> anyhow::Result<()> {
        settings(&request.request.configuration).map(|_| ())
    }

    async fn create(
        &self,
        request: &IndexProviderRequest,
    ) -> anyhow::Result<Arc<dyn ComputationIndexProvider>> {
        let Settings {
            path,
            archive,
            direct_io,
            sync_writes,
            budget,
        } = settings(&request.request.configuration)?;
        let path = match &request.storage_root {
            Some(root) => {
                anyhow::ensure!(
                    path.is_relative(),
                    "RocksDB index 'path' must be relative to the host's storage directory"
                );
                // `root/.` cannot be created while `root` is missing.
                root.join(
                    path.components()
                        .filter(|component| !matches!(component, Component::CurDir))
                        .collect::<PathBuf>(),
                )
            }
            None => path,
        };
        let budget = match budget {
            Some(bytes) => RocksDbMemoryBudget::from_total_budget_bytes(bytes)?,
            None => self
                .budget
                .get_or_init(RocksDbMemoryBudget::default)
                .clone(),
        };
        Ok(Arc::new(RocksDbComputationProvider::new(
            path,
            RocksIndexOptions::new(archive, direct_io, budget).with_sync_writes(sync_writes),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_computation_plugin_sdk::{ProviderCreateRequest, ProviderScope};
    use serde_json::json;

    fn request(configuration: Value, root: Option<PathBuf>) -> IndexProviderRequest {
        IndexProviderRequest {
            request: ProviderCreateRequest {
                implementation: ImplementationIdentity::try_new(ROCKSDB_INDEXES, "1").unwrap(),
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

    #[tokio::test]
    async fn factory_validates_paths_and_creates_durable_providers() -> anyhow::Result<()> {
        let mut definition = plugin()?;
        let providers = definition.split_index_providers();
        assert_eq!(providers.len(), 1);
        let (metadata, factory) = &providers[0];
        assert_eq!(metadata.category, ProviderCategory::Indexes);
        assert!(!metadata.volatile);
        let directory = tempfile::tempdir()?;
        let provider = factory
            .create(&request(
                json!({"path": "data", "enableArchive": true}),
                Some(directory.path().into()),
            ))
            .await?;
        assert!(!provider.is_volatile());
        assert_eq!(
            provider.durability(),
            drasi_core::computation::StorageDurability::LOCAL_PROCESS_RESTART
        );
        let synced = factory
            .create(&request(
                json!({"path": "synced", "syncWrites": true}),
                Some(directory.path().into()),
            ))
            .await?;
        assert_eq!(
            synced.durability(),
            drasi_core::computation::StorageDurability::LOCAL_POWER_LOSS
        );
        for invalid in [json!({"path": "../escape"}), json!({"path": " "})] {
            assert!(factory.validate(&request(invalid, None)).is_err());
        }
        assert!(factory
            .create(&request(
                json!({"path": directory.path()}),
                Some(directory.path().into())
            ))
            .await
            .is_err());
        assert!(factory
            .create(&request(
                json!({"memoryBudgetBytes": 8 * 1024 * 1024}),
                None
            ))
            .await
            .is_ok());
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
        Ok(())
    }
}
