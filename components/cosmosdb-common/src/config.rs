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

//! Cosmos DB authentication, connection configuration, and lazy container initialization.

use std::fmt;
use std::sync::Arc;

use azure_core::credentials::{Secret, TokenCredential};
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::models::{ContainerProperties, IndexingPolicy};
use azure_data_cosmos::options::{
    BinaryEncodingOptions, ConnectionPoolOptions, Region, ServerCertificateValidation,
};
use azure_data_cosmos::{
    AccountEndpoint, AccountReference, CosmosClient, CosmosRuntime, RoutingStrategy,
};
use tokio::sync::OnceCell;

use crate::ops::is_conflict;

/// Authentication method for connecting to Azure Cosmos DB.
#[derive(Clone)]
pub enum CosmosDbAuth {
    /// Authenticate with an account endpoint URL and shared account key.
    AccountKey { endpoint: String, key: String },
    /// Authenticate with a Cosmos DB connection string (`AccountEndpoint=...;AccountKey=...`).
    ConnectionString(String),
    /// Authenticate with Microsoft Entra ID using any [`TokenCredential`].
    EntraId {
        endpoint: String,
        credential: Arc<dyn TokenCredential>,
    },
}

impl fmt::Debug for CosmosDbAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CosmosDbAuth::AccountKey { endpoint, .. } => f
                .debug_struct("AccountKey")
                .field("endpoint", endpoint)
                .field("key", &"<redacted>")
                .finish(),
            CosmosDbAuth::ConnectionString(_) => f
                .debug_tuple("ConnectionString")
                .field(&"<redacted>")
                .finish(),
            CosmosDbAuth::EntraId { endpoint, .. } => f
                .debug_struct("EntraId")
                .field("endpoint", endpoint)
                .field("credential", &"<TokenCredential>")
                .finish(),
        }
    }
}

/// Shared connection and provisioning settings for a Cosmos DB container-backed component.
#[derive(Clone, Debug)]
pub struct CosmosConnectionConfig {
    pub auth: CosmosDbAuth,
    pub database: String,
    pub container: String,
    pub partition_key_prefix: Option<String>,
    pub auto_create_resources: bool,
    pub binary_encoding: bool,
    pub emulator_mode: bool,
    pub region: Option<String>,
}

impl CosmosConnectionConfig {
    pub fn new(
        auth: CosmosDbAuth,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self {
            auth,
            database: database.into(),
            container: container.into(),
            partition_key_prefix: None,
            auto_create_resources: false,
            binary_encoding: true,
            emulator_mode: false,
            region: None,
        }
    }

    pub fn with_account_key(
        endpoint: impl Into<String>,
        key: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::new(
            CosmosDbAuth::AccountKey {
                endpoint: endpoint.into(),
                key: key.into(),
            },
            database,
            container,
        )
    }

    pub fn with_connection_string(
        connection_string: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::new(
            CosmosDbAuth::ConnectionString(connection_string.into()),
            database,
            container,
        )
    }

    pub fn with_credential(
        endpoint: impl Into<String>,
        credential: Arc<dyn TokenCredential>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::new(
            CosmosDbAuth::EntraId {
                endpoint: endpoint.into(),
                credential,
            },
            database,
            container,
        )
    }

    pub fn with_partition_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.partition_key_prefix = if prefix.is_empty() {
            None
        } else {
            Some(prefix)
        };
        self
    }

    pub fn with_auto_create_resources(mut self, enabled: bool) -> Self {
        self.auto_create_resources = enabled;
        self
    }

    pub fn with_binary_encoding(mut self, enabled: bool) -> Self {
        self.binary_encoding = enabled;
        self
    }

    pub fn with_emulator_mode(mut self, enabled: bool) -> Self {
        self.emulator_mode = enabled;
        if enabled {
            self.binary_encoding = false;
        }
        self
    }

    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    /// Format a logical partition key value, applying `partition_key_prefix` if configured.
    pub fn format_partition_key(&self, raw: &str) -> String {
        match &self.partition_key_prefix {
            Some(prefix) => format!("{prefix}{raw}"),
            None => raw.to_string(),
        }
    }
}

/// Lazily initialized Cosmos DB [`ContainerClient`] handle shared across operations.
pub struct CosmosContainerHandle {
    config: CosmosConnectionConfig,
    indexing_policy: IndexingPolicy,
    container_client: OnceCell<ContainerClient>,
}

impl fmt::Debug for CosmosContainerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosContainerHandle")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl CosmosContainerHandle {
    pub fn new(config: CosmosConnectionConfig, indexing_policy: IndexingPolicy) -> Self {
        Self {
            config,
            indexing_policy,
            container_client: OnceCell::new(),
        }
    }

    pub fn config(&self) -> &CosmosConnectionConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut CosmosConnectionConfig {
        &mut self.config
    }

    /// Return (and lazily initialize) the shared [`ContainerClient`].
    pub async fn container_client(&self) -> Result<ContainerClient, String> {
        let client = self
            .container_client
            .get_or_try_init(|| self.init_container_client())
            .await?;
        Ok(client.clone())
    }

    async fn build_cosmos_client(&self) -> Result<CosmosClient, String> {
        let allow_insecure_http = self.config.emulator_mode;
        let account = match &self.config.auth {
            CosmosDbAuth::AccountKey { endpoint, key } => {
                let ep = validate_endpoint_for_mode(Some(endpoint.clone()), allow_insecure_http)?;
                let parsed: AccountEndpoint = ep
                    .parse()
                    .map_err(|e| format!("invalid Cosmos DB endpoint '{ep}': {e}"))?;
                AccountReference::with_authentication_key(parsed, Secret::from(key.clone()))
            }
            CosmosDbAuth::ConnectionString(conn_str) => {
                let (endpoint, key) =
                    parse_connection_string_for_mode(conn_str, allow_insecure_http)?;
                let parsed: AccountEndpoint = endpoint
                    .parse()
                    .map_err(|e| format!("invalid Cosmos DB endpoint '{endpoint}': {e}"))?;
                AccountReference::with_authentication_key(parsed, Secret::from(key))
            }
            CosmosDbAuth::EntraId {
                endpoint,
                credential,
            } => {
                let ep = validate_endpoint_for_mode(Some(endpoint.clone()), allow_insecure_http)?;
                let parsed: AccountEndpoint = ep
                    .parse()
                    .map_err(|e| format!("invalid Cosmos DB endpoint '{ep}': {e}"))?;
                AccountReference::with_credential(parsed, credential.clone())
            }
        };

        let strategy = match &self.config.region {
            Some(r) if !r.trim().is_empty() => {
                RoutingStrategy::ProximityTo(Region::from(r.clone()))
            }
            _ => RoutingStrategy::PreferredRegions(Vec::new()),
        };

        let mut builder = CosmosClient::builder().with_binary_encoding_options(
            BinaryEncodingOptions::new().with_enabled(self.config.binary_encoding),
        );

        if self.config.emulator_mode {
            let pool = ConnectionPoolOptions::builder()
                .with_is_http2_allowed(false)
                .with_gateway_v2_disabled(true)
                .with_server_certificate_validation(
                    ServerCertificateValidation::RequiredUnlessEmulator,
                )
                .build()
                .map_err(|e| format!("failed to build Cosmos emulator connection pool: {e}"))?;
            let runtime = CosmosRuntime::builder()
                .with_connection_pool(pool)
                .build()
                .await
                .map_err(|e| format!("failed to build Cosmos emulator runtime: {e}"))?;
            builder = builder.with_runtime(runtime);
        }

        builder
            .build(account, strategy)
            .await
            .map_err(|e| format!("failed to build CosmosClient: {e}"))
    }

    async fn init_container_client(&self) -> Result<ContainerClient, String> {
        let client = self.build_cosmos_client().await?;
        let is_entra = matches!(self.config.auth, CosmosDbAuth::EntraId { .. });

        if self.config.auto_create_resources {
            if let Err(err) = client.create_database(&self.config.database, None).await {
                if !is_conflict(&err) {
                    if is_entra {
                        return Err(format!(
                            "failed to auto-create Cosmos DB database '{}' with Entra ID auth \
                             (data-plane RBAC does not allow control-plane creation; pre-provision \
                             the database/container or set auto_create_resources=false): {err}",
                            self.config.database
                        ));
                    }
                    return Err(format!(
                        "failed to create Cosmos DB database '{}': {err}",
                        self.config.database
                    ));
                }
            }

            let db_client = client.database_client(self.config.database.clone());
            let props = ContainerProperties::new(self.config.container.clone(), "/pk".into())
                .with_indexing_policy(self.indexing_policy.clone());
            if let Err(err) = db_client.create_container(props, None).await {
                if !is_conflict(&err) {
                    if is_entra {
                        return Err(format!(
                            "failed to auto-create Cosmos DB container '{}/{}' with Entra ID auth \
                             (data-plane RBAC does not allow control-plane creation; pre-provision \
                             the container or set auto_create_resources=false): {err}",
                            self.config.database, self.config.container
                        ));
                    }
                    return Err(format!(
                        "failed to create Cosmos DB container '{}/{}': {err}",
                        self.config.database, self.config.container
                    ));
                }
            }
        }

        client
            .database_client(self.config.database.clone())
            .container_client(self.config.container.clone(), None)
            .await
            .map_err(|e| {
                format!(
                    "failed to open Cosmos DB container '{}/{}': {e}",
                    self.config.database, self.config.container
                )
            })
    }
}

/// Returns `true` when `endpoint` uses `http://` targeting a loopback host
/// (`localhost`, `127.0.0.1`, or `[::1]`) with a valid host boundary (`:`, `/`, or end).
fn is_loopback_http_endpoint(endpoint: &str) -> bool {
    let lower = endpoint.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    for host in ["localhost", "127.0.0.1", "[::1]"] {
        if let Some(after) = rest.strip_prefix(host) {
            if after.is_empty() || after.starts_with(':') || after.starts_with('/') {
                return true;
            }
        }
    }
    false
}

fn check_endpoint_scheme(
    endpoint: &str,
    label: &str,
    allow_insecure_http: bool,
) -> Result<(), String> {
    let lower = endpoint.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(());
    }
    if lower.starts_with("http://") {
        if allow_insecure_http || is_loopback_http_endpoint(endpoint) {
            return Ok(());
        }
        return Err(format!(
            "Cosmos DB '{label}' must use 'https://' for non-loopback hosts unless emulator_mode is enabled, got: {endpoint}"
        ));
    }
    Err(format!(
        "Cosmos DB '{label}' must start with 'https://' (or loopback 'http://'), got: {endpoint}"
    ))
}

/// Parse a Cosmos DB connection string (`AccountEndpoint=...;AccountKey=...;`)
/// into `(endpoint, account_key)`.
///
/// Requires `https://` unless the endpoint host is loopback (`localhost`, `127.0.0.1`, `[::1]`).
pub fn parse_connection_string(conn_str: &str) -> Result<(String, String), String> {
    parse_connection_string_for_mode(conn_str, false)
}

/// Parse a Cosmos DB connection string, optionally allowing non-loopback `http://`
/// endpoints when `allow_insecure_http` (i.e. `emulator_mode`) is enabled.
pub fn parse_connection_string_for_mode(
    conn_str: &str,
    allow_insecure_http: bool,
) -> Result<(String, String), String> {
    let mut endpoint: Option<String> = None;
    let mut key: Option<String> = None;

    for part in conn_str.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((k, v)) = part.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("AccountEndpoint") {
                endpoint = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("AccountKey") {
                key = Some(v.to_string());
            }
        }
    }

    let endpoint = endpoint
        .filter(|e| !e.is_empty())
        .ok_or_else(|| "Cosmos DB connection string is missing 'AccountEndpoint'".to_string())?;
    check_endpoint_scheme(&endpoint, "AccountEndpoint", allow_insecure_http)?;

    let key = key
        .filter(|k| !k.is_empty())
        .ok_or_else(|| "Cosmos DB connection string is missing 'AccountKey'".to_string())?;

    Ok((endpoint, key))
}

/// Validate an endpoint URL string, requiring `https://` unless the host is loopback.
pub fn validate_endpoint(endpoint: Option<String>) -> Result<String, String> {
    validate_endpoint_for_mode(endpoint, false)
}

/// Validate an endpoint URL string, requiring `https://` unless the host is loopback
/// or `allow_insecure_http` (i.e. `emulator_mode`) is enabled.
pub fn validate_endpoint_for_mode(
    endpoint: Option<String>,
    allow_insecure_http: bool,
) -> Result<String, String> {
    let ep = endpoint
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Cosmos DB 'endpoint' is required".to_string())?;
    check_endpoint_scheme(&ep, "endpoint", allow_insecure_http)?;
    Ok(ep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_connection_string_valid() {
        let cs = "AccountEndpoint=https://myacct.documents.azure.com:443/;AccountKey=abc123==;";
        let (ep, key) = parse_connection_string(cs).expect("valid connection string");
        assert_eq!(ep, "https://myacct.documents.azure.com:443/");
        assert_eq!(key, "abc123==");
    }

    #[test]
    fn parse_connection_string_case_insensitive_and_http() {
        let cs = "accountendpoint=http://127.0.0.1:8081/;accountkey=C2y6yDjf=="; // DevSkim: ignore DS137138 DS162092
        let (ep, key) = parse_connection_string(cs).expect("valid");
        assert_eq!(ep, "http://127.0.0.1:8081/"); // DevSkim: ignore DS137138 DS162092
        assert_eq!(key, "C2y6yDjf==");
    }

    #[test]
    fn parse_connection_string_rejects_missing_parts() {
        assert!(parse_connection_string("AccountEndpoint=https://example.com").is_err());
        assert!(parse_connection_string("AccountKey=secret==").is_err());
        assert!(parse_connection_string("AccountEndpoint=ftp://bad;AccountKey=secret==").is_err());
    }

    #[test]
    fn cleartext_http_rejected_outside_loopback_and_emulator_mode() {
        // Non-loopback http:// rejected by default (including lookalike localhost.evil.com).
        assert!(validate_endpoint(Some("http://cosmos.example.com:443/".into())).is_err());
        assert!(validate_endpoint(Some("http://localhost.evil.com/".into())).is_err());
        assert!(parse_connection_string(
            "AccountEndpoint=http://cosmos.example.com/;AccountKey=secret=="
        )
        .is_err());

        // Loopback http:// allowed without emulator_mode.
        assert!(validate_endpoint(Some("http://localhost:8081/".into())).is_ok());
        assert!(validate_endpoint(Some("http://127.0.0.1:8081/".into())).is_ok());
        assert!(validate_endpoint(Some("http://[::1]:8081/".into())).is_ok());

        // Container-network http:// allowed explicitly in emulator_mode.
        assert!(
            validate_endpoint_for_mode(Some("http://cosmos-emulator:8081/".into()), true).is_ok()
        );
        assert!(parse_connection_string_for_mode(
            "AccountEndpoint=http://cosmos-emulator:8081/;AccountKey=secret==",
            true
        )
        .is_ok());
    }

    #[test]
    fn partition_key_prefix_formatting() {
        let cfg = CosmosConnectionConfig::with_account_key(
            "https://acct.documents.azure.com:443/",
            "key==",
            "drasi",
            "shared",
        );
        assert_eq!(cfg.format_partition_key("my-store"), "my-store");

        let prefixed = cfg.with_partition_key_prefix("state:");
        assert_eq!(prefixed.format_partition_key("my-store"), "state:my-store");
    }
}
