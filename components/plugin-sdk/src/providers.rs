// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider factories: secret stores, identity providers and (in-process
//! only) index providers. A provider is a Host resource that graphs bind by
//! role; it is not a graph component and has no lifecycle hooks, ports or Host
//! services. Each factory publishes [`ProviderFactoryMetadata`] and is
//! registered with [`crate::PluginDefinition::with_providers`].
//!
//! Factories are configuration-only: `validate` and `create` perform no I/O.
//! Readiness I/O belongs in the provider's `open`, cleanup in its `close`.

pub(crate) mod activation_credentials;
pub(crate) mod identity;
pub(crate) mod secret_store;

use crate::metadata::ProviderFactoryMetadata;
use drasi_contracts::ImplementationIdentity;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};

/// Where a provider is constructed: the owning instance, the graph for a
/// graph-owned resource, and the resource or host instance name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderScope {
    pub instance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
    pub resource: String,
}

impl ProviderScope {
    pub fn validate(&self) -> anyhow::Result<()> {
        for (name, value) in [
            ("instance", Some(&self.instance)),
            ("graph", self.graph.as_ref()),
            ("resource", Some(&self.resource)),
        ] {
            if let Some(value) = value {
                anyhow::ensure!(
                    !value.is_empty()
                        && value.len() <= 1024
                        && !value.chars().any(char::is_control),
                    "invalid provider scope {name}"
                );
            }
        }
        Ok(())
    }
}

/// One provider construction. `configuration` is the resolved,
/// schema-validated configuration object; it may contain secret material and
/// is never printed by `Debug`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCreateRequest {
    pub implementation: ImplementationIdentity,
    pub configuration_version: u32,
    pub configuration: serde_json::Value,
    pub scope: ProviderScope,
}

impl fmt::Debug for ProviderCreateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderCreateRequest")
            .field("implementation", &self.implementation)
            .field("configuration_version", &self.configuration_version)
            .field("configuration", &"[REDACTED]")
            .field("scope", &self.scope)
            .finish()
    }
}

impl ProviderCreateRequest {
    /// The request targets the factory's identity and configuration version,
    /// and its configuration satisfies the published schema and details.
    pub fn validate(&self, metadata: &ProviderFactoryMetadata) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.implementation.name == metadata.implementation.name
                && self.implementation.version == metadata.implementation.version
                && self
                    .implementation
                    .plugin
                    .as_ref()
                    .is_none_or(|plugin| Some(plugin) == metadata.implementation.plugin.as_ref()),
            "provider request targets another implementation"
        );
        anyhow::ensure!(
            self.configuration_version == metadata.configuration_version,
            "provider request uses configuration version {} but the factory accepts {}",
            self.configuration_version,
            metadata.configuration_version
        );
        self.scope.validate()?;
        metadata.configuration.validate(&self.configuration)?;
        metadata.details.validate(&self.configuration)?;
        Ok(())
    }
}

/// Why a provider request failed. Only `Unavailable` is retryable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderErrorReason {
    NotFound,
    Denied,
    Invalid,
    Unavailable,
}

impl ProviderErrorReason {
    pub fn as_str(self) -> &'static str {
        use crate::abi::providers::reason;
        match self {
            Self::NotFound => reason::NOT_FOUND,
            Self::Denied => reason::DENIED,
            Self::Invalid => reason::INVALID,
            Self::Unavailable => reason::UNAVAILABLE,
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        use crate::abi::providers::reason;
        Some(match value {
            reason::NOT_FOUND => Self::NotFound,
            reason::DENIED => Self::Denied,
            reason::INVALID => Self::Invalid,
            reason::UNAVAILABLE => Self::Unavailable,
            _ => return None,
        })
    }
    pub fn is_retryable(self) -> bool {
        self == Self::Unavailable
    }
}

impl fmt::Display for ProviderErrorReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A provider request failure. The message must never contain secret
/// material; hosts log it only at debug level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub reason: ProviderErrorReason,
    pub message: String,
}

impl ProviderError {
    pub fn new(reason: ProviderErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::NotFound, message)
    }
    pub fn denied(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::Denied, message)
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::Invalid, message)
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::Unavailable, message)
    }
    pub fn is_retryable(&self) -> bool {
        self.reason.is_retryable()
    }

    /// The transport failure carrying this error across the ABI.
    pub fn into_failure(self) -> crate::transport::Failure {
        let failure = crate::transport::Failure::failed(bounded_message(&self.message))
            .with_data(serde_json::json!({"reason": self.reason.as_str()}));
        if self.reason.is_retryable() {
            failure.retryable()
        } else {
            failure
        }
    }

    /// The provider error a transport failure carries, if any.
    pub fn from_failure(failure: &crate::transport::Failure) -> Option<Self> {
        let reason = failure
            .data
            .as_ref()?
            .get("reason")?
            .as_str()
            .and_then(ProviderErrorReason::parse)?;
        Some(Self::new(reason, failure.message.clone()))
    }
}

/// At most 4096 bytes of a provider message, cut at a character boundary.
pub(crate) fn bounded_message(message: &str) -> String {
    const LIMIT: usize = 4096;
    if message.len() <= LIMIT {
        return message.to_owned();
    }
    let mut end = LIMIT;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_owned()
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.reason, self.message)
    }
}
impl std::error::Error for ProviderError {}

/// An in-process index provider construction. `storage_root` is the Host's
/// storage directory for this provider, when it has one; file-backed
/// providers resolve relative paths against it.
#[cfg(feature = "indexes")]
#[derive(Debug, Clone)]
pub struct IndexProviderRequest {
    pub request: ProviderCreateRequest,
    pub storage_root: Option<std::path::PathBuf>,
}

/// A static-only index provider factory (category `indexes`). It is
/// registered through the same plugin definition as other providers but never
/// crosses the ABI: `ExportedPlugin::new` refuses it, and Host code links it
/// in process. Because the Host constructs the factory, it may hold Host
/// objects such as a shared memory budget.
#[cfg(feature = "indexes")]
#[async_trait::async_trait]
pub trait IndexProviderFactory: Send + Sync + 'static {
    fn metadata(&self) -> ProviderFactoryMetadata;
    /// Pure validation beyond the published schema. No I/O.
    fn validate(&self, _request: &IndexProviderRequest) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        request: &IndexProviderRequest,
    ) -> anyhow::Result<Arc<dyn drasi_core::graph::IndexProvider>>;
}

/// One provider factory of a plugin definition.
#[derive(Clone)]
pub enum ProviderFactory {
    SecretStore(Arc<dyn crate::providers::secret_store::SecretStoreFactory>),
    Identity(Arc<dyn crate::providers::identity::IdentityProviderFactory>),
    #[cfg(feature = "indexes")]
    Indexes(Arc<dyn IndexProviderFactory>),
}

impl ProviderFactory {
    pub fn metadata(&self) -> ProviderFactoryMetadata {
        match self {
            Self::SecretStore(factory) => factory.metadata(),
            Self::Identity(factory) => factory.metadata(),
            #[cfg(feature = "indexes")]
            Self::Indexes(factory) => factory.metadata(),
        }
    }
    pub fn category(&self) -> crate::metadata::ProviderCategory {
        use crate::metadata::ProviderCategory;
        match self {
            Self::SecretStore(_) => ProviderCategory::SecretStore,
            Self::Identity(_) => ProviderCategory::Identity,
            #[cfg(feature = "indexes")]
            Self::Indexes(_) => ProviderCategory::Index,
        }
    }
}

impl fmt::Debug for ProviderFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ProviderFactory")
            .field(&self.metadata().implementation)
            .finish()
    }
}

pub(crate) fn encode<T: Serialize>(value: &T, limit: usize) -> anyhow::Result<Vec<u8>> {
    Ok(drasi_contracts::encode_bounded_messagepack(value, limit)?)
}

pub(crate) fn decode<'de, T: Deserialize<'de>>(
    bytes: &'de [u8],
    limit: usize,
) -> anyhow::Result<T> {
    Ok(drasi_contracts::decode_bounded_messagepack(bytes, limit)?)
}

/// Encode a provider creation request for the providers extension.
pub fn encode_create_request(request: &ProviderCreateRequest) -> anyhow::Result<Vec<u8>> {
    encode(request, crate::abi::providers::MAX_CREATE_BYTES)
}

/// Decode a provider creation request of the providers extension.
pub fn decode_create_request(bytes: &[u8]) -> anyhow::Result<ProviderCreateRequest> {
    decode(bytes, crate::abi::providers::MAX_CREATE_BYTES)
}

/// Encode provider factory metadata for the providers extension.
pub fn encode_metadata(metadata: &[ProviderFactoryMetadata]) -> anyhow::Result<Vec<u8>> {
    encode(&metadata, crate::abi::MAX_METADATA_BYTES)
}

/// Decode provider factory metadata of the providers extension.
pub fn decode_metadata(bytes: &[u8]) -> anyhow::Result<Vec<ProviderFactoryMetadata>> {
    decode(bytes, crate::abi::MAX_METADATA_BYTES)
}
