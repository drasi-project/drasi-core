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
use drasi_contracts::{
    ChangeClass, Claim, ConfigurationRefusal, ImplementationIdentity, KindCapabilities,
};
use drasi_core::{graph::StateStore, interface::StorageDurability};
use drasi_plugin_sdk::{
    config::Field, config::Schema, config::ValueType, PluginDefinition, ProviderFactory,
    ProviderFactoryMetadata, ResourceRole, StateStoreFactory, StateStoreRequest,
};
use serde_json::Value;

use super::GarnetGraphStateStore;

/// The provider kind.
pub const GARNET_STATE_STORE: &str = "drasi.state-store/garnet";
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
            "processRestart when the server's persistence and eviction configuration \
             guarantees that committed data survives a Drasi restart (the server keeps the data \
             without evicting it): the store then provides persistence. Without it the store \
             provides no persistence, and components that require it refuse it.",
        )
        .allowed([Value::from("processRestart")])
        .change(ChangeClass::Runtime),
    ])
}

/// Creates [`GarnetGraphStateStore`]s.
pub struct GarnetStateStoreFactory;

fn settings(configuration: &Value) -> anyhow::Result<(String, bool, StorageDurability)> {
    let connection = configuration
        .get("connectionString")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            ConfigurationRefusal::at(
                "connectionString",
                "Garnet indexes require a nonempty connectionString",
            )
        })?;
    ConfigurationRefusal::ensure(
        connection.starts_with("redis://") || connection.starts_with("rediss://"),
        "connectionString",
        "Garnet connectionString must be a redis:// or rediss:// URL",
    )?;
    let archive = configuration
        .get("enableArchive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let durability = match configuration.get("durability").and_then(Value::as_str) {
        None => StorageDurability::UNKNOWN,
        Some("processRestart") => StorageDurability::LOCAL_PROCESS_RESTART,
        Some(other) => {
            return Err(ConfigurationRefusal::at(
                "durability",
                format!("unknown Garnet durability '{other}'"),
            )
            .into())
        }
    };
    Ok((connection.to_owned(), archive, durability))
}

#[async_trait]
impl StateStoreFactory for GarnetStateStoreFactory {
    // INVARIANT: valid Garnet state store identity
    #[allow(clippy::expect_used)]
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new(GARNET_STATE_STORE, "1")
                .expect("valid Garnet state store identity"),
            ResourceRole::StateStore,
            CONFIGURATION_VERSION,
            &configuration(),
        )
        // A store provides both storage services, and `persistence` only
        // when its configuration declares that the server keeps the data
        // across a restart.
        .with_kind_capabilities(KindCapabilities::state_store())
    }

    fn validate(&self, request: &StateStoreRequest) -> anyhow::Result<()> {
        settings(&request.request.configuration).map(|_| ())
    }

    /// A Garnet store provides both storage services, and `persistence`
    /// only when its configuration declares that the server keeps the data
    /// across a restart (`durability: processRestart`).
    fn declare(&self, configuration: &Value) -> anyhow::Result<Vec<Claim>> {
        let (_, _, durability) = settings(configuration)?;
        Ok(drasi_contracts::state_store_claims(durability))
    }

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let (connection, archive, durability) = settings(&request.request.configuration)?;
        Ok(Arc::new(
            GarnetGraphStateStore::new(connection, archive).with_durability(durability),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{Capability, FingerprintChange, InstanceClaims};
    use drasi_plugin_sdk::{ProviderCreateRequest, ProviderScope};
    use serde_json::json;

    fn request(configuration: Value) -> StateStoreRequest {
        StateStoreRequest {
            request: ProviderCreateRequest {
                implementation: ImplementationIdentity::try_new(GARNET_STATE_STORE, "1").unwrap(),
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
    /// `durability: processRestart`.
    #[tokio::test]
    async fn persistence_is_provided_only_by_configuration() -> anyhow::Result<()> {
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
            let provider = factory.create(&request(configuration)).await?;
            assert_eq!(provider.durability(), expected);
            let provided = drasi_contracts::state_store_claims(provider.durability());
            assert_eq!(provided, claims, "{durability:?}");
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
            (
                json!({"connectionString": "redis://localhost:6379", "durability": "powerLoss"}),
                "durability",
            ),
            (
                json!({"connectionString": "redis://localhost:6379", "durability": "storageLoss"}),
                "durability",
            ),
        ] {
            let error = factory
                .validate(&request(configuration.clone()))
                .unwrap_err();
            assert_eq!(
                ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
                Some(field),
                "{configuration}"
            );
        }
    }

    /// The server and the archive decide the data kept (`state`); the
    /// declared durability only what the store provides (`runtime`). A
    /// connection string given through a secret never moves either.
    #[test]
    fn fingerprints_follow_what_each_setting_changes() {
        let metadata = GarnetStateStoreFactory.metadata();
        let base = json!({
            "connectionString": "redis://a:6379",
            "enableArchive": false,
            "durability": "processRestart",
        });
        let before = metadata.fingerprints(&base, &[]);
        for (field, value, expected) in [
            (
                "connectionString",
                json!("redis://b:6379"),
                FingerprintChange::State,
            ),
            ("enableArchive", json!(true), FingerprintChange::State),
            ("durability", Value::Null, FingerprintChange::Runtime),
        ] {
            let mut changed = base.clone();
            if value.is_null() {
                changed.as_object_mut().unwrap().remove(field);
            } else {
                changed[field] = value;
            }
            assert_eq!(
                metadata.fingerprints(&changed, &[]).change_from(&before),
                expected,
                "{field}"
            );
        }
        let secret = ["/connectionString".to_owned()];
        let mut other_secret = base.clone();
        other_secret["connectionString"] = json!("redis://user:other@a:6379");
        assert_eq!(
            metadata
                .fingerprints(&other_secret, &secret)
                .change_from(&metadata.fingerprints(&base, &secret)),
            FingerprintChange::None
        );
    }
}
