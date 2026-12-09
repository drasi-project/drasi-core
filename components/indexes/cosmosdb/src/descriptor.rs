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

//! Plugin descriptor and configuration DTO for the Azure Cosmos DB index backend.
//!
//! Gated behind the `plugin-descriptor` cargo feature so the Cosmos DB backend
//! can participate in the standard Drasi plugin configuration pipeline
//! (`ConfigValue` env-var/secret resolution + OpenAPI schema).

use std::sync::Arc;

use anyhow::Context;
use azure_core::credentials::TokenCredential;
use azure_identity::{
    DeveloperToolsCredential, ManagedIdentityCredential, ManagedIdentityCredentialOptions,
    UserAssignedId, WorkloadIdentityCredential,
};
use drasi_core::interface::IndexBackendPlugin;
use drasi_cosmosdb_common::{parse_connection_string_for_mode, validate_endpoint_for_mode};
use drasi_plugin_sdk::prelude::*;
use utoipa::OpenApi;

use crate::CosmosDbIndexProvider;

fn default_false() -> ConfigValueBool {
    ConfigValue::Static(false)
}

/// Authentication method for the Cosmos DB index backend configuration DTO.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CosmosDbAuthMethod {
    /// Shared account key authentication (requires `endpoint` + `accountKey`).
    AccountKey,
    /// Cosmos DB connection string (`AccountEndpoint=...;AccountKey=...`).
    ConnectionString,
    /// System-assigned Azure Managed Identity (requires `endpoint`).
    #[default]
    ManagedIdentity,
    /// User-assigned Azure Managed Identity (requires `endpoint` + `clientId`).
    ManagedIdentityUserAssigned,
    /// Azure Kubernetes Workload Identity (requires `endpoint`).
    WorkloadIdentity,
    /// Local Azure developer tools credential chain (e.g. `az login`; requires `endpoint`).
    DeveloperTools,
}

/// Configuration DTO for the Azure Cosmos DB index backend plugin.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CosmosDbIndexConfigDto {
    /// Authentication method. Defaults to `managed_identity` unless `connectionString`
    /// or `accountKey` is provided without an explicit `authMethod`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<CosmosDbAuthMethod>,

    /// Cosmos DB account endpoint URL, e.g. `https://<account>.documents.azure.com:443/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueString>)]
    pub endpoint: Option<ConfigValue<String>>,

    /// Shared account key (used when `authMethod` is `account_key`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueString>)]
    pub account_key: Option<ConfigValue<String>>,

    /// Full Cosmos DB connection string (used when `authMethod` is `connection_string`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueString>)]
    pub connection_string: Option<ConfigValue<String>>,

    /// Client ID for user-assigned managed identity (`managed_identity_user_assigned`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueString>)]
    pub client_id: Option<ConfigValue<String>>,

    /// Cosmos DB database name.
    #[schema(value_type = ConfigValueString)]
    pub database: ConfigValue<String>,

    /// Cosmos DB container name (must be partitioned on `/pk`).
    #[schema(value_type = ConfigValueString)]
    pub container: ConfigValue<String>,

    /// Optional preferred Azure region for proximity routing (e.g. `"East US"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueString>)]
    pub region: Option<ConfigValue<String>>,

    /// Optional prefix prepended to logical partition keys (e.g. `"idx:"`) when sharing
    /// one Cosmos DB container across indexes, state store, and WAL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueString>)]
    pub partition_key_prefix: Option<ConfigValue<String>>,

    /// Optional per-query rollback-safe committed-document LRU cache size.
    /// Defaults to `4096`; set to `0` to disable in-process read caching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ConfigValueUsize>)]
    pub cache_size: Option<ConfigValue<usize>>,

    /// Enable the archive index for `past()` point-in-time queries.
    #[serde(default = "default_false")]
    #[schema(value_type = ConfigValueBool)]
    pub enable_archive: ConfigValue<bool>,

    /// Opt in to sequential chunked commits when a session exceeds Cosmos DB's
    /// 100-op / ~1.8 MB TransactionalBatch limit (default: `false`, fail fast).
    #[serde(default = "default_false")]
    #[schema(value_type = ConfigValueBool)]
    pub allow_chunked_commits: ConfigValue<bool>,

    /// Auto-create the database and container (`/pk`) if they do not exist.
    /// Defaults to `false` (Entra ID data-plane RBAC does not permit creation).
    #[serde(default = "default_false")]
    #[schema(value_type = ConfigValueBool)]
    pub auto_create_resources: ConfigValue<bool>,

    /// Disable Cosmos binary JSON encoding (required for the Linux vNext emulator).
    #[serde(default = "default_false")]
    #[schema(value_type = ConfigValueBool)]
    pub disable_binary_encoding: ConfigValue<bool>,

    /// Enable emulator transport mode (disables binary encoding + Gateway V2 and allows
    /// emulator loopback certificates).
    #[serde(default = "default_false")]
    #[schema(value_type = ConfigValueBool)]
    pub emulator_mode: ConfigValue<bool>,
}

#[derive(utoipa::OpenApi)]
#[openapi(components(schemas(CosmosDbIndexConfigDto, CosmosDbAuthMethod)))]
struct CosmosDbIndexSchemas;

/// Descriptor for the Azure Cosmos DB index backend plugin.
pub struct CosmosDbIndexDescriptor;

impl CosmosDbIndexDescriptor {
    async fn create_provider(
        &self,
        config_json: &serde_json::Value,
    ) -> anyhow::Result<CosmosDbIndexProvider> {
        let dto: CosmosDbIndexConfigDto = serde_json::from_value(config_json.clone())
            .context("Failed to deserialize Cosmos DB index backend configuration")?;

        let mapper = DtoMapper::new();
        let database = mapper
            .resolve_string(&dto.database)
            .await
            .context("Failed to resolve Cosmos DB index 'database'")?;
        let container = mapper
            .resolve_string(&dto.container)
            .await
            .context("Failed to resolve Cosmos DB index 'container'")?;
        let endpoint = mapper
            .resolve_optional_string(&dto.endpoint)
            .await
            .context("Failed to resolve Cosmos DB index 'endpoint'")?;
        let account_key = mapper
            .resolve_optional_string(&dto.account_key)
            .await
            .context("Failed to resolve Cosmos DB index 'accountKey'")?;
        let connection_string = mapper
            .resolve_optional_string(&dto.connection_string)
            .await
            .context("Failed to resolve Cosmos DB index 'connectionString'")?;
        let client_id = mapper
            .resolve_optional_string(&dto.client_id)
            .await
            .context("Failed to resolve Cosmos DB index 'clientId'")?;
        let region = mapper
            .resolve_optional_string(&dto.region)
            .await
            .context("Failed to resolve Cosmos DB index 'region'")?;
        let partition_key_prefix = mapper
            .resolve_optional_string(&dto.partition_key_prefix)
            .await
            .context("Failed to resolve Cosmos DB index 'partitionKeyPrefix'")?;
        let cache_size = mapper
            .resolve_optional(&dto.cache_size)
            .await
            .context("Failed to resolve Cosmos DB index 'cacheSize'")?;
        let enable_archive = mapper
            .resolve_typed(&dto.enable_archive)
            .await
            .context("Failed to resolve Cosmos DB index 'enableArchive'")?;
        let allow_chunked_commits = mapper
            .resolve_typed(&dto.allow_chunked_commits)
            .await
            .context("Failed to resolve Cosmos DB index 'allowChunkedCommits'")?;
        let auto_create_resources = mapper
            .resolve_typed(&dto.auto_create_resources)
            .await
            .context("Failed to resolve Cosmos DB index 'autoCreateResources'")?;
        let disable_binary_encoding = mapper
            .resolve_typed(&dto.disable_binary_encoding)
            .await
            .context("Failed to resolve Cosmos DB index 'disableBinaryEncoding'")?;
        let emulator_mode = mapper
            .resolve_typed(&dto.emulator_mode)
            .await
            .context("Failed to resolve Cosmos DB index 'emulatorMode'")?;

        if database.trim().is_empty() {
            anyhow::bail!("Cosmos DB index 'database' must not be empty");
        }
        if container.trim().is_empty() {
            anyhow::bail!("Cosmos DB index 'container' must not be empty");
        }

        // Infer auth method when omitted: connectionString -> accountKey -> managed_identity.
        let auth_method = match dto.auth_method {
            Some(method) => method,
            None if connection_string.is_some() => CosmosDbAuthMethod::ConnectionString,
            None if account_key.is_some() => CosmosDbAuthMethod::AccountKey,
            None => CosmosDbAuthMethod::ManagedIdentity,
        };

        let mut provider = match auth_method {
            CosmosDbAuthMethod::ConnectionString => {
                let cs = connection_string
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Cosmos DB index 'connectionString' is required for connection_string auth"
                        )
                    })?;
                parse_connection_string_for_mode(&cs, emulator_mode)
                    .map_err(|e| anyhow::anyhow!(e))?;
                CosmosDbIndexProvider::with_connection_string(cs, database, container)
            }
            CosmosDbAuthMethod::AccountKey => {
                let ep = validate_endpoint_anyhow(endpoint, emulator_mode)?;
                let key = account_key
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Cosmos DB index 'accountKey' is required for account_key auth"
                        )
                    })?;
                CosmosDbIndexProvider::with_account_key(ep, key, database, container)
            }
            CosmosDbAuthMethod::ManagedIdentity => {
                let ep = validate_endpoint_anyhow(endpoint, emulator_mode)?;
                let cred: Arc<dyn TokenCredential> = ManagedIdentityCredential::new(None)
                    .context("Failed to create ManagedIdentityCredential")?;
                CosmosDbIndexProvider::with_credential(ep, cred, database, container)
            }
            CosmosDbAuthMethod::ManagedIdentityUserAssigned => {
                let ep = validate_endpoint_anyhow(endpoint, emulator_mode)?;
                let cid = client_id
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Cosmos DB index 'clientId' is required for managed_identity_user_assigned auth"
                        )
                    })?;
                let opts = ManagedIdentityCredentialOptions {
                    user_assigned_id: Some(UserAssignedId::ClientId(cid)),
                    ..Default::default()
                };
                let cred: Arc<dyn TokenCredential> = ManagedIdentityCredential::new(Some(opts))
                    .context("Failed to create user-assigned ManagedIdentityCredential")?;
                CosmosDbIndexProvider::with_credential(ep, cred, database, container)
            }
            CosmosDbAuthMethod::WorkloadIdentity => {
                let ep = validate_endpoint_anyhow(endpoint, emulator_mode)?;
                let cred: Arc<dyn TokenCredential> = WorkloadIdentityCredential::new(None)
                    .context("Failed to create WorkloadIdentityCredential")?;
                CosmosDbIndexProvider::with_credential(ep, cred, database, container)
            }
            CosmosDbAuthMethod::DeveloperTools => {
                let ep = validate_endpoint_anyhow(endpoint, emulator_mode)?;
                let cred: Arc<dyn TokenCredential> = DeveloperToolsCredential::new(None)
                    .context("Failed to create DeveloperToolsCredential")?;
                CosmosDbIndexProvider::with_credential(ep, cred, database, container)
            }
        };

        provider = provider
            .with_enable_archive(enable_archive)
            .with_allow_chunked_commits(allow_chunked_commits)
            .with_auto_create_resources(auto_create_resources)
            .with_binary_encoding(!disable_binary_encoding);

        if emulator_mode {
            provider = provider.with_emulator_mode(true);
        }
        if let Some(r) = region.filter(|s| !s.trim().is_empty()) {
            provider = provider.with_region(r);
        }
        if let Some(prefix) = partition_key_prefix.filter(|s| !s.is_empty()) {
            provider = provider.with_partition_key_prefix(prefix);
        }
        if let Some(cap) = cache_size {
            provider = provider.with_cache_size(Some(cap));
        }

        Ok(provider)
    }
}

fn validate_endpoint_anyhow(
    endpoint: Option<String>,
    allow_insecure_http: bool,
) -> anyhow::Result<String> {
    validate_endpoint_for_mode(endpoint, allow_insecure_http).map_err(|e| anyhow::anyhow!(e))
}

#[async_trait]
impl IndexBackendPluginDescriptor for CosmosDbIndexDescriptor {
    fn kind(&self) -> &str {
        "cosmosdb"
    }

    fn config_version(&self) -> &str {
        "1.0.0"
    }

    fn config_schema_json(&self) -> String {
        let api = CosmosDbIndexSchemas::openapi();
        serde_json::to_string(
            &api.components
                .as_ref()
                .expect("OpenAPI components missing")
                .schemas,
        )
        .expect("Failed to serialize config schema")
    }

    fn config_schema_name(&self) -> &str {
        "index.cosmosdb.CosmosDbIndexConfig"
    }

    fn display_name(&self) -> Option<&str> {
        Some("Azure Cosmos DB Index Backend")
    }

    fn display_description(&self) -> Option<&str> {
        Some("Persistent distributed index storage backed by Azure Cosmos DB (NoSQL API).")
    }

    async fn create_index_backend(
        &self,
        config_json: &serde_json::Value,
    ) -> anyhow::Result<Arc<dyn IndexBackendPlugin>> {
        Ok(Arc::new(self.create_provider(config_json).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_descriptor_metadata() {
        let d = CosmosDbIndexDescriptor;
        assert_eq!(d.kind(), "cosmosdb");
        assert_eq!(d.config_version(), "1.0.0");
        assert_eq!(d.config_schema_name(), "index.cosmosdb.CosmosDbIndexConfig");
        let schema = d.config_schema_json();
        assert!(schema.contains("CosmosDbIndexConfigDto"));
        assert!(schema.contains("CosmosDbAuthMethod"));
    }

    #[tokio::test]
    async fn test_create_with_connection_string() {
        let json = serde_json::json!({
            "connectionString": "AccountEndpoint=https://acct.documents.azure.com:443/;AccountKey=secret==;",
            "database": "drasi",
            "container": "indexes",
            "enableArchive": true,
            "autoCreateResources": true
        });
        let provider = CosmosDbIndexDescriptor
            .create_provider(&json)
            .await
            .expect("create");
        assert_eq!(provider.database(), "drasi");
        assert_eq!(provider.container(), "indexes");
        assert!(provider.is_archive_enabled());
        assert!(provider.is_auto_create_enabled());
        assert!(!provider.is_volatile());
    }

    #[tokio::test]
    async fn test_create_with_account_key_and_emulator_mode() {
        let json = serde_json::json!({
            "endpoint": "http://127.0.0.1:8081/", // DevSkim: ignore DS137138 DS162092
            "accountKey": "test-account-key==",
            "database": "drasi",
            "container": "indexes",
            "emulatorMode": true
        });
        let provider = CosmosDbIndexDescriptor
            .create_provider(&json)
            .await
            .expect("create");
        assert!(provider.is_emulator_mode());
        assert!(!provider.is_binary_encoding_enabled());
    }

    #[tokio::test]
    async fn test_create_with_developer_tools_entra_id() {
        let json = serde_json::json!({
            "authMethod": "developer_tools",
            "endpoint": "https://acct.documents.azure.com:443/",
            "database": "drasi",
            "container": "indexes",
            "region": "East US"
        });
        let provider = CosmosDbIndexDescriptor
            .create_provider(&json)
            .await
            .expect("create");
        assert_eq!(provider.region(), Some("East US"));
        assert!(!provider.is_auto_create_enabled());
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn test_create_with_env_var_resolution() {
        std::env::set_var(
            "TEST_COSMOS_CONN",
            "AccountEndpoint=https://envacct.documents.azure.com:443/;AccountKey=envkey==;",
        );
        let json = serde_json::json!({
            "connectionString": { "kind": "EnvironmentVariable", "name": "TEST_COSMOS_CONN" },
            "database": "drasi",
            "container": "indexes"
        });
        let provider = CosmosDbIndexDescriptor
            .create_index_backend(&json)
            .await
            .expect("create");
        assert!(!provider.is_volatile());
        std::env::remove_var("TEST_COSMOS_CONN");
    }

    #[tokio::test]
    async fn test_rejects_missing_and_invalid_fields() {
        // Empty database
        let err = CosmosDbIndexDescriptor
            .create_provider(&serde_json::json!({
                "connectionString": "AccountEndpoint=https://acct.documents.azure.com:443/;AccountKey=k==;",
                "database": "",
                "container": "indexes"
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("database"));

        // Invalid endpoint scheme
        let err = CosmosDbIndexDescriptor
            .create_provider(&serde_json::json!({
                "authMethod": "account_key",
                "endpoint": "acct.documents.azure.com",
                "accountKey": "k==",
                "database": "drasi",
                "container": "indexes"
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("https://"));

        // Unknown field rejected by deny_unknown_fields
        let err = CosmosDbIndexDescriptor
            .create_provider(&serde_json::json!({
                "connectionString": "AccountEndpoint=https://acct.documents.azure.com:443/;AccountKey=k==;",
                "database": "drasi",
                "container": "indexes",
                "unknownSetting": true
            }))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("deserialize"));
    }
}
