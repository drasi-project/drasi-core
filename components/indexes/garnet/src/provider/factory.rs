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

//! The in-process `drasi.garnet/indexes` provider factory.

use std::sync::Arc;

use async_trait::async_trait;
use drasi_contracts::ImplementationIdentity;
use drasi_core::{graph::IndexProvider, interface::StorageDurability};
use drasi_plugin_sdk::{
    config::Field, config::Schema, config::ValueType, IndexProviderFactory, IndexProviderRequest,
    PluginDefinition, ProviderCategory, ProviderFactory, ProviderFactoryMetadata,
};
use serde_json::Value;

use super::GarnetGraphIndexProvider;

/// The provider kind.
pub const GARNET_INDEXES: &str = "drasi.garnet/indexes";
/// The configuration version the factory accepts.
pub const CONFIGURATION_VERSION: u32 = 1;

/// The static-only plugin publishing [`GarnetIndexesFactory`].
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        vec![ProviderFactory::Indexes(Arc::new(GarnetIndexesFactory))],
    )
}

fn configuration() -> Schema {
    Schema::new([
        Field::new(
            "connectionString",
            ValueType::String,
            true,
            "Redis or Garnet connection URL, such as redis://host:6379. It may contain a \
             password, so supply it through a reference.",
        ),
        Field::new(
            "enableArchive",
            ValueType::Boolean,
            false,
            "Keep the archive index for point-in-time queries.",
        )
        .default(Value::from(false)),
        Field::new(
            "durability",
            ValueType::String,
            false,
            "The failures committed data survives, as the server's persistence and eviction \
             configuration guarantees: processRestart (a Drasi restart; the server keeps the \
             data without evicting it) or powerLoss (the server also syncs each write, such as \
             appendfsync always). Without it the provider declares no durability and persistent \
             queries refuse it.",
        )
        .allowed([Value::from("processRestart"), Value::from("powerLoss")]),
    ])
}

/// Creates [`GarnetGraphIndexProvider`]s.
pub struct GarnetIndexesFactory;

fn settings(configuration: &Value) -> anyhow::Result<(String, bool, StorageDurability)> {
    let connection = configuration
        .get("connectionString")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Garnet indexes require a nonempty connectionString"))?;
    anyhow::ensure!(
        connection.starts_with("redis://") || connection.starts_with("rediss://"),
        "Garnet connectionString must be a redis:// or rediss:// URL"
    );
    let archive = configuration
        .get("enableArchive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let durability = match configuration.get("durability").and_then(Value::as_str) {
        None => StorageDurability::UNKNOWN,
        Some("processRestart") => StorageDurability::LOCAL_PROCESS_RESTART,
        Some("powerLoss") => StorageDurability::LOCAL_POWER_LOSS,
        Some(other) => anyhow::bail!("unknown Garnet durability '{other}'"),
    };
    Ok((connection.to_owned(), archive, durability))
}

#[async_trait]
impl IndexProviderFactory for GarnetIndexesFactory {
    // INVARIANT: valid Garnet index provider identity
    #[allow(clippy::expect_used)]
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new(GARNET_INDEXES, "1")
                .expect("valid Garnet index provider identity"),
            ProviderCategory::Index,
            CONFIGURATION_VERSION,
            &configuration(),
        )
        // A store keeps its data across a process restart (a temporary one
        // does not).
        .with_kind_capabilities(
            drasi_plugin_sdk::contracts::KindCapabilities::new().with_may_provide(
                drasi_plugin_sdk::contracts::Claim::component(
                    drasi_plugin_sdk::contracts::Capability::Persistence,
                ),
            ),
        )
    }

    fn validate(&self, request: &IndexProviderRequest) -> anyhow::Result<()> {
        settings(&request.request.configuration).map(|_| ())
    }

    async fn create(
        &self,
        request: &IndexProviderRequest,
    ) -> anyhow::Result<Arc<dyn IndexProvider>> {
        let (connection, archive, durability) = settings(&request.request.configuration)?;
        Ok(Arc::new(
            GarnetGraphIndexProvider::new(connection, archive).with_durability(durability),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::{ProviderCreateRequest, ProviderScope};
    use serde_json::json;

    fn request(configuration: Value) -> IndexProviderRequest {
        IndexProviderRequest {
            request: ProviderCreateRequest {
                implementation: ImplementationIdentity::try_new(GARNET_INDEXES, "1").unwrap(),
                configuration_version: CONFIGURATION_VERSION,
                configuration,
                scope: ProviderScope {
                    instance: "instance".into(),
                    graph: None,
                    resource: "indexes".into(),
                },
            },
            storage_root: None,
        }
    }

    #[tokio::test]
    async fn durability_is_declared_only_by_configuration() -> anyhow::Result<()> {
        let factory = GarnetIndexesFactory;
        for (durability, expected) in [
            (None, StorageDurability::UNKNOWN),
            (
                Some("processRestart"),
                StorageDurability::LOCAL_PROCESS_RESTART,
            ),
            (Some("powerLoss"), StorageDurability::LOCAL_POWER_LOSS),
        ] {
            let mut configuration = json!({"connectionString": "redis://localhost:6379"});
            if let Some(durability) = durability {
                configuration["durability"] = json!(durability);
            }
            let provider = factory.create(&request(configuration)).await?;
            assert_eq!(provider.durability(), expected);
        }
        assert!(factory
            .validate(&request(json!({
                "connectionString": "redis://localhost:6379",
                "durability": "storageLoss",
            })))
            .is_err());
        Ok(())
    }
}
