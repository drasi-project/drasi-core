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

//! The in-process `drasi.state-store/garnet` provider factory.

use std::sync::Arc;

use async_trait::async_trait;
use drasi_contracts::KindCapabilities;
use drasi_core::graph::{StateStore, StorageDurability};
use drasi_plugin_sdk::{
    PluginDefinition, ProviderFactory, ProviderFactoryMetadata, ResourceRole, StateStoreFactory,
    StateStoreRequest,
};
use serde_json::Value;

use super::config::{self, GarnetStateStoreConfig};
use super::GarnetGraphStateStore;

/// The provider kind.
pub const GARNET_KIND: &str = "drasi.state-store/garnet";
/// The configuration version the factory accepts.
pub const CONFIGURATION_VERSION: u32 = 1;

/// The static-only plugin publishing [`GarnetStateStoreFactory`].
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        vec![ProviderFactory::StateStore(Arc::new(
            GarnetStateStoreFactory,
        ))],
    )
}

/// Creates [`GarnetGraphStateStore`]s.
pub struct GarnetStateStoreFactory;

#[async_trait]
impl StateStoreFactory for GarnetStateStoreFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(GARNET_KIND),
            ResourceRole::StateStore,
            CONFIGURATION_VERSION,
            &config::definition(),
        )
        // A store provides both storage services, and `persistence` only
        // when its configuration declares that the server keeps the data
        // across a restart.
        .with_kind_capabilities(KindCapabilities::state_store())
    }

    fn validate(&self, request: &StateStoreRequest) -> anyhow::Result<()> {
        GarnetStateStoreConfig::parse(&request.request.configuration).map(|_| ())
    }

    /// A Garnet store survives a restart only when its configuration
    /// declares that the server keeps the data (`durability:
    /// processRestart`).
    fn durability(&self, configuration: &Value) -> anyhow::Result<StorageDurability> {
        Ok(GarnetStateStoreConfig::parse(configuration)?.durability)
    }

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let config = GarnetStateStoreConfig::parse(&request.request.configuration)?;
        let mut store = GarnetGraphStateStore::new(config.connection_string, config.enable_archive)
            .with_durability(config.durability);
        if let Some(password) = config.password {
            store = store.with_credentials(config.username, password);
        }
        Ok(Arc::new(store))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{
        Capability, Claim, ConfigurationRefusal, FingerprintChange, InstanceClaims,
    };
    use drasi_core::interface::StorageDurability;
    use drasi_plugin_sdk::{ProviderCreateRequest, ProviderScope};
    use serde_json::json;

    fn request(configuration: Value) -> StateStoreRequest {
        StateStoreRequest {
            request: ProviderCreateRequest {
                implementation: drasi_plugin_sdk::implementation(GARNET_KIND),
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

    /// The server's persistence is not visible to the provider, so a store
    /// provides `persistence` exactly when its configuration declares
    /// `durability: processRestart`, and `declare` says so before the store
    /// exists.
    #[tokio::test]
    async fn persistence_is_declared_only_by_configuration() -> anyhow::Result<()> {
        let factory = GarnetStateStoreFactory;
        let metadata = factory.metadata();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())?;
        for (durability, expected, claims) in [
            (
                None,
                StorageDurability::UNKNOWN,
                vec![
                    Claim::component(Capability::IndexedState),
                    Claim::component(Capability::KeyValueState),
                ],
            ),
            (
                Some("processRestart"),
                StorageDurability::LOCAL_PROCESS_RESTART,
                vec![
                    Claim::component(Capability::Persistence),
                    Claim::component(Capability::IndexedState),
                    Claim::component(Capability::KeyValueState),
                ],
            ),
        ] {
            let mut configuration = json!({"connectionString": "redis://localhost:6379"});
            if let Some(durability) = durability {
                configuration["durability"] = json!(durability);
            }
            let declared = (&factory as &dyn StateStoreFactory).declare(&configuration)?;
            assert_eq!(declared, claims, "{durability:?}");
            let provider = factory.create(&request(configuration)).await?;
            assert_eq!(provider.durability(), expected);
            let provided = drasi_contracts::state_store_claims(provider.durability());
            assert_eq!(provided, declared, "{durability:?}");
            metadata.kind_capabilities.admits(
                &InstanceClaims {
                    provides: provided,
                    requires: Vec::new(),
                },
                &metadata.kind_sites(),
            )?;
        }
        Ok(())
    }

    #[test]
    fn refusals_name_their_setting() {
        let factory = GarnetStateStoreFactory;
        for (configuration, field) in [
            (json!({}), "connectionString"),
            (json!({"connectionString": " "}), "connectionString"),
            (json!({"connectionString": "http://x"}), "connectionString"),
            (json!({"connectionString": "redis://"}), "connectionString"),
            (
                json!({"connectionString": "rediss://localhost:6379"}),
                "connectionString",
            ),
            (
                json!({"connectionString": "redis://localhost:6379/x"}),
                "connectionString",
            ),
            (
                json!({"connectionString": "redis://:hunter2@localhost:6379"}),
                "connectionString",
            ),
            (
                json!({"connectionString": "redis://drasi:hunter2@localhost:6379"}),
                "connectionString",
            ),
            (
                json!({"connectionString": "redis://drasi@localhost:6379"}),
                "connectionString",
            ),
            (
                json!({"connectionString": "redis://localhost:6379", "username": "drasi"}),
                "username",
            ),
            (
                json!({"connectionString": "redis://localhost:6379", "durability": "powerLoss"}),
                "durability",
            ),
            (
                json!({"connectionString": "redis://localhost:6379", "durability": "storageLoss"}),
                "durability",
            ),
        ] {
            for error in [
                factory
                    .validate(&request(configuration.clone()))
                    .unwrap_err(),
                (&factory as &dyn StateStoreFactory)
                    .declare(&configuration)
                    .unwrap_err(),
            ] {
                assert_eq!(
                    ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
                    Some(field),
                    "{configuration}"
                );
                assert!(
                    !format!("{error:#}").contains("hunter2"),
                    "a refusal never repeats a credential: {error:#}"
                );
            }
        }
    }

    /// The server (host, port and database) and the archive decide the data
    /// kept (`state`); the declared durability and the credentials only what
    /// the store provides and how it reaches the server (`runtime`). The
    /// credentials are secret fields, so their values never enter a
    /// fingerprint.
    #[test]
    fn fingerprints_follow_what_each_setting_changes() {
        let metadata = GarnetStateStoreFactory.metadata();
        let base = json!({
            "connectionString": "redis://a:6379/0",
            "username": "drasi",
            "password": "one",
            "enableArchive": false,
            "durability": "processRestart",
        });
        let before = metadata.fingerprints(&base, &[]);
        for (field, value, expected) in [
            (
                "connectionString",
                json!("redis://b:6379/0"),
                FingerprintChange::State,
            ),
            (
                "connectionString",
                json!("redis://a:6380/0"),
                FingerprintChange::State,
            ),
            (
                "connectionString",
                json!("redis://a:6379/1"),
                FingerprintChange::State,
            ),
            ("enableArchive", json!(true), FingerprintChange::State),
            ("durability", Value::Null, FingerprintChange::Runtime),
            ("username", json!("other"), FingerprintChange::None),
            ("password", json!("two"), FingerprintChange::None),
            ("username", Value::Null, FingerprintChange::Runtime),
        ] {
            let mut changed = base.clone();
            if value.is_null() {
                changed.as_object_mut().unwrap().remove(field);
            } else {
                changed[field] = value.clone();
            }
            assert_eq!(
                metadata.fingerprints(&changed, &[]).change_from(&before),
                expected,
                "{field}: {value}"
            );
        }
    }
}
