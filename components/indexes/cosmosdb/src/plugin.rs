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

//! Azure Cosmos DB Index Backend Plugin (`CosmosDbIndexProvider`).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use azure_core::credentials::{Secret, TokenCredential};
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::models::{
    CompositeIndex, CompositeIndexOrder, CompositeIndexProperty, ContainerProperties, IndexingMode,
    IndexingPolicy,
};
use azure_data_cosmos::options::{
    BinaryEncodingOptions, ConnectionPoolOptions, Region, ServerCertificateValidation,
};
use azure_data_cosmos::{
    AccountEndpoint, AccountReference, CosmosClient, CosmosRuntime, RoutingStrategy,
};
use drasi_core::interface::{
    CreatedIndexes, ElementIndex, IndexBackendPlugin, IndexError, IndexSet, ResultIndex,
};
use tokio::sync::OnceCell;

use crate::checkpoint::CosmosCheckpointStore;
use crate::element_index::CosmosElementIndex;
use crate::future_queue::CosmosFutureQueue;
use crate::live_results::CosmosLiveResultsWriter;
use crate::outbox::CosmosOutboxWriter;
use crate::result_index::CosmosResultIndex;
use crate::session_state::{is_conflict, CosmosSessionControl, CosmosSessionState};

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

/// Azure Cosmos DB (NoSQL API) index backend provider.
///
/// All index structures for a query share a single Cosmos DB container and
/// logical partition key (`/pk` = `query_id`), enabling single-partition
/// queries and atomic `TransactionalBatch` commits across elements, archive,
/// results, future queue, checkpoints, outbox, and live results.
///
/// The underlying [`ContainerClient`] is initialized lazily on first use and
/// shared across all queries created by this provider.
pub struct CosmosDbIndexProvider {
    auth: CosmosDbAuth,
    database: String,
    container: String,
    enable_archive: bool,
    auto_create_resources: bool,
    binary_encoding: bool,
    emulator_mode: bool,
    region: Option<String>,
    container_client: OnceCell<ContainerClient>,
}

impl fmt::Debug for CosmosDbIndexProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosDbIndexProvider")
            .field("auth", &self.auth)
            .field("database", &self.database)
            .field("container", &self.container)
            .field("enable_archive", &self.enable_archive)
            .field("auto_create_resources", &self.auto_create_resources)
            .field("binary_encoding", &self.binary_encoding)
            .field("emulator_mode", &self.emulator_mode)
            .field("region", &self.region)
            .finish()
    }
}

impl CosmosDbIndexProvider {
    /// Create a provider authenticated with an endpoint URL and shared account key.
    pub fn with_account_key(
        endpoint: impl Into<String>,
        key: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_auth(
            CosmosDbAuth::AccountKey {
                endpoint: endpoint.into(),
                key: key.into(),
            },
            database,
            container,
        )
    }

    /// Create a provider authenticated with a Cosmos DB connection string
    /// (`AccountEndpoint=...;AccountKey=...`).
    pub fn with_connection_string(
        connection_string: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_auth(
            CosmosDbAuth::ConnectionString(connection_string.into()),
            database,
            container,
        )
    }

    /// Create a provider authenticated with Microsoft Entra ID (`TokenCredential`).
    pub fn with_credential(
        endpoint: impl Into<String>,
        credential: Arc<dyn TokenCredential>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_auth(
            CosmosDbAuth::EntraId {
                endpoint: endpoint.into(),
                credential,
            },
            database,
            container,
        )
    }

    fn from_auth(
        auth: CosmosDbAuth,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self {
            auth,
            database: database.into(),
            container: container.into(),
            enable_archive: false,
            auto_create_resources: false,
            binary_encoding: true,
            emulator_mode: false,
            region: None,
            container_client: OnceCell::new(),
        }
    }

    /// Enable or disable the archive index for `past()` temporal queries (default: `false`).
    pub fn with_enable_archive(mut self, enable_archive: bool) -> Self {
        self.enable_archive = enable_archive;
        self
    }

    /// Opt in to automatically creating the database and container (`/pk` + recommended
    /// composite indexing policy) if they do not exist (default: `false`).
    ///
    /// Note: Azure Cosmos DB data-plane RBAC (Entra ID) does not support creating
    /// databases or containers; this option requires key-based authentication or
    /// pre-provisioned resources.
    pub fn with_auto_create_resources(mut self, auto_create_resources: bool) -> Self {
        self.auto_create_resources = auto_create_resources;
        self
    }

    /// Enable or disable Cosmos binary JSON wire encoding (default: `true`).
    ///
    /// Must be set to `false` when connecting to the Azure Cosmos DB Linux vNext emulator.
    pub fn with_binary_encoding(mut self, enabled: bool) -> Self {
        self.binary_encoding = enabled;
        self
    }

    /// Configure client transport options for the local Azure Cosmos DB Linux vNext emulator.
    ///
    /// When enabled, this disables binary JSON encoding, disables Gateway V2 (so
    /// `TransactionalBatch` works cleanly against the vNext emulator), and uses
    /// `ServerCertificateValidation::RequiredUnlessEmulator`.
    pub fn with_emulator_mode(mut self, enabled: bool) -> Self {
        self.emulator_mode = enabled;
        if enabled {
            self.binary_encoding = false;
        }
        self
    }

    /// Specify the preferred Azure region for proximity routing (e.g. `"East US"`).
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    pub fn database(&self) -> &str {
        &self.database
    }

    pub fn container(&self) -> &str {
        &self.container
    }

    pub fn is_archive_enabled(&self) -> bool {
        self.enable_archive
    }

    pub fn is_auto_create_enabled(&self) -> bool {
        self.auto_create_resources
    }

    pub fn is_binary_encoding_enabled(&self) -> bool {
        self.binary_encoding
    }

    pub fn is_emulator_mode(&self) -> bool {
        self.emulator_mode
    }

    pub fn region(&self) -> Option<&str> {
        self.region.as_deref()
    }

    /// Return (and lazily initialize) the shared [`ContainerClient`].
    pub async fn container_client(&self) -> Result<ContainerClient, IndexError> {
        let client = self
            .container_client
            .get_or_try_init(|| self.init_container_client())
            .await?;
        Ok(client.clone())
    }

    async fn build_cosmos_client(&self) -> Result<CosmosClient, IndexError> {
        let account = match &self.auth {
            CosmosDbAuth::AccountKey { endpoint, key } => {
                let parsed: AccountEndpoint =
                    endpoint.parse().map_err(IndexError::connection_failed)?;
                AccountReference::with_authentication_key(parsed, Secret::from(key.clone()))
            }
            CosmosDbAuth::ConnectionString(conn_str) => {
                let (endpoint, key) = parse_connection_string(conn_str)
                    .map_err(|e| IndexError::connection_failed(std::io::Error::other(e)))?;
                let parsed: AccountEndpoint =
                    endpoint.parse().map_err(IndexError::connection_failed)?;
                AccountReference::with_authentication_key(parsed, Secret::from(key))
            }
            CosmosDbAuth::EntraId {
                endpoint,
                credential,
            } => {
                let parsed: AccountEndpoint =
                    endpoint.parse().map_err(IndexError::connection_failed)?;
                AccountReference::with_credential(parsed, credential.clone())
            }
        };

        let strategy = match &self.region {
            Some(r) if !r.trim().is_empty() => {
                RoutingStrategy::ProximityTo(Region::from(r.clone()))
            }
            _ => RoutingStrategy::PreferredRegions(Vec::new()),
        };

        let mut builder = CosmosClient::builder().with_binary_encoding_options(
            BinaryEncodingOptions::new().with_enabled(self.binary_encoding),
        );

        if self.emulator_mode {
            let pool = ConnectionPoolOptions::builder()
                .with_gateway_v2_disabled(true)
                .with_server_certificate_validation(
                    ServerCertificateValidation::RequiredUnlessEmulator,
                )
                .build()
                .map_err(IndexError::connection_failed)?;
            let runtime = CosmosRuntime::builder()
                .with_connection_pool(pool)
                .build()
                .await
                .map_err(IndexError::connection_failed)?;
            builder = builder.with_runtime(runtime);
        }

        builder
            .build(account, strategy)
            .await
            .map_err(IndexError::connection_failed)
    }

    async fn init_container_client(&self) -> Result<ContainerClient, IndexError> {
        let client = self.build_cosmos_client().await?;
        let is_entra = matches!(self.auth, CosmosDbAuth::EntraId { .. });

        if self.auto_create_resources {
            if let Err(err) = client.create_database(&self.database, None).await {
                if !is_conflict(&err) {
                    if is_entra {
                        return Err(IndexError::connection_failed(std::io::Error::other(
                            format!(
                                "failed to auto-create Cosmos DB database '{}' with Entra ID auth \
                                 (data-plane RBAC does not allow control-plane creation; pre-provision \
                                 the database/container or set auto_create_resources=false): {err}",
                                self.database
                            ),
                        )));
                    }
                    return Err(IndexError::connection_failed(err));
                }
            }

            let db_client = client.database_client(self.database.clone());
            let props = ContainerProperties::new(self.container.clone(), "/pk".into())
                .with_indexing_policy(default_indexing_policy());
            if let Err(err) = db_client.create_container(props, None).await {
                if !is_conflict(&err) {
                    if is_entra {
                        return Err(IndexError::connection_failed(std::io::Error::other(
                            format!(
                                "failed to auto-create Cosmos DB container '{}/{}' with Entra ID auth \
                                 (data-plane RBAC does not allow control-plane creation; pre-provision \
                                 the container or set auto_create_resources=false): {err}",
                                self.database, self.container
                            ),
                        )));
                    }
                    return Err(IndexError::connection_failed(err));
                }
            }
        }

        client
            .database_client(self.database.clone())
            .container_client(self.container.clone(), None)
            .await
            .map_err(IndexError::connection_failed)
    }
}

#[async_trait]
impl IndexBackendPlugin for CosmosDbIndexProvider {
    async fn create_indexes(&self, query_id: &str) -> Result<CreatedIndexes, IndexError> {
        let container = self.container_client().await?;

        let session_state = Arc::new(CosmosSessionState::new(query_id, container.clone()));
        let session_control = Arc::new(CosmosSessionControl::new(session_state.clone()));

        let raw_element_index = Arc::new(CosmosElementIndex::new(
            query_id,
            self.enable_archive,
            session_state.clone(),
        ));
        let raw_result_index = Arc::new(CosmosResultIndex::new(query_id, session_state.clone()));
        let future_queue = Arc::new(CosmosFutureQueue::new(query_id, session_state.clone()));
        let checkpoint_store =
            Arc::new(CosmosCheckpointStore::new(query_id, session_state.clone()));
        let outbox_writer = Arc::new(
            CosmosOutboxWriter::new(query_id, container.clone())
                .with_session_state(session_state.clone()),
        );
        let live_results_writer = Arc::new(
            CosmosLiveResultsWriter::new(query_id, container).with_session_state(session_state),
        );

        let element_index: Arc<dyn ElementIndex> = raw_element_index.clone();
        let result_index: Arc<dyn ResultIndex> = raw_result_index;

        Ok(CreatedIndexes {
            set: IndexSet {
                element_index,
                archive_index: raw_element_index,
                result_index,
                future_queue,
                session_control,
            },
            checkpoint_store: Some(checkpoint_store),
            outbox_writer: Some(outbox_writer),
            live_results_writer: Some(live_results_writer),
        })
    }

    fn is_volatile(&self) -> bool {
        false
    }
}

/// Recommended Cosmos DB container indexing policy for Drasi index storage.
///
/// Excludes opaque base64 payload fields (`/data/?`, `/slots/?`, `/sourcePosition/?`)
/// to reduce write RU cost and defines composite indexes for ordered queries
/// across archive versions, lazy sorted sets, future queue items, and outbox sequences.
pub fn default_indexing_policy() -> IndexingPolicy {
    let mut policy = IndexingPolicy::default()
        .with_indexing_mode(IndexingMode::Consistent)
        .with_included_path("/*")
        .with_excluded_path("/data/?")
        .with_excluded_path("/slots/?")
        .with_excluded_path("/sourcePosition/?")
        .with_excluded_path("/\"_etag\"/?");
    policy.automatic = true;

    // Archive queries: (docType, elementKey, effectiveFromKey ASC/DESC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/elementKey",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/effectiveFromKey",
                CompositeIndexOrder::Ascending,
            )),
    );
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/elementKey",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/effectiveFromKey",
                CompositeIndexOrder::Descending,
            )),
    );

    // Lazy sorted set queries: (docType, setId, sortKey ASC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/setId",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/sortKey",
                CompositeIndexOrder::Ascending,
            )),
    );

    // Future queue queries: (docType, dueTimeKey ASC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/dueTimeKey",
                CompositeIndexOrder::Ascending,
            )),
    );

    // Outbox queries: (docType, seqKey ASC/DESC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/seqKey",
                CompositeIndexOrder::Ascending,
            )),
    );
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/seqKey",
                CompositeIndexOrder::Descending,
            )),
    );

    policy
}

/// Parse a Cosmos DB connection string (`AccountEndpoint=...;AccountKey=...;`)
/// into `(endpoint, account_key)`.
pub(crate) fn parse_connection_string(conn_str: &str) -> Result<(String, String), String> {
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
    if !endpoint.starts_with("https://") && !endpoint.starts_with("http://") {
        return Err(format!(
            "Cosmos DB 'AccountEndpoint' must start with 'https://' or 'http://', got: {endpoint}"
        ));
    }

    let key = key
        .filter(|k| !k.is_empty())
        .ok_or_else(|| "Cosmos DB connection string is missing 'AccountKey'".to_string())?;

    Ok((endpoint, key))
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
    fn provider_builders_and_accessors() {
        let p = CosmosDbIndexProvider::with_account_key(
            "https://acct.documents.azure.com:443/",
            "key==",
            "drasi",
            "indexes",
        )
        .with_enable_archive(true)
        .with_auto_create_resources(true)
        .with_region("East US");

        assert_eq!(p.database(), "drasi");
        assert_eq!(p.container(), "indexes");
        assert!(p.is_archive_enabled());
        assert!(p.is_auto_create_enabled());
        assert!(p.is_binary_encoding_enabled());
        assert!(!p.is_emulator_mode());
        assert_eq!(p.region(), Some("East US"));
        assert!(!p.is_volatile());
    }

    #[test]
    fn emulator_mode_disables_binary_encoding() {
        let p = CosmosDbIndexProvider::with_account_key(
            "http://127.0.0.1:8081/", // DevSkim: ignore DS137138 DS162092
            "key==",
            "drasi",
            "indexes",
        )
        .with_emulator_mode(true);
        assert!(p.is_emulator_mode());
        assert!(!p.is_binary_encoding_enabled());
    }

    #[test]
    fn default_indexing_policy_excludes_payloads_and_includes_composites() {
        let policy = default_indexing_policy();
        assert!(policy.automatic);
        assert_eq!(policy.indexing_mode, Some(IndexingMode::Consistent));
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/data/?"));
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/slots/?"));
        assert_eq!(policy.composite_indexes.len(), 6);
    }
}
