// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider factories: secret stores, identity providers and (in-process
//! only) state stores. A provider is a Host resource that graphs bind by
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
    /// The owning DrasiLib instance.
    pub instance: String,
    /// The graph, for a graph-owned resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
    /// The resource or Host instance name.
    pub resource: String,
}

impl ProviderScope {
    /// Checks that every name is nonempty, at most 1024 bytes and free of control
    /// characters.
    ///
    /// # Errors
    ///
    /// Returns an error naming the invalid part.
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
    /// The implementation to construct.
    pub implementation: ImplementationIdentity,
    /// The version of the configuration schema.
    pub configuration_version: u32,
    /// The resolved configuration.
    pub configuration: serde_json::Value,
    /// Where the provider is constructed.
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
    /// Checks that the request targets the factory's identity and
    /// configuration version, and that its configuration satisfies the
    /// published schema and details.
    ///
    /// # Errors
    ///
    /// Returns an error describing the first mismatch.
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
    /// The requested item does not exist.
    NotFound,
    /// Access was refused.
    Denied,
    /// The request was malformed or out of bounds.
    Invalid,
    /// The backing system is unavailable; retryable.
    Unavailable,
}

impl ProviderErrorReason {
    /// Returns the reason as its wire name.
    pub fn as_str(self) -> &'static str {
        use crate::abi::providers::reason;
        match self {
            Self::NotFound => reason::NOT_FOUND,
            Self::Denied => reason::DENIED,
            Self::Invalid => reason::INVALID,
            Self::Unavailable => reason::UNAVAILABLE,
        }
    }
    /// Parses a reason's wire name.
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
    /// Returns whether the reason is retryable (only `Unavailable`).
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
    /// Why the request failed.
    pub reason: ProviderErrorReason,
    /// A message without secret material.
    pub message: String,
}

impl ProviderError {
    /// Returns an error of a reason and message.
    pub fn new(reason: ProviderErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
    /// Returns a [`NotFound`](ProviderErrorReason::NotFound) error.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::NotFound, message)
    }
    /// Returns a [`Denied`](ProviderErrorReason::Denied) error.
    pub fn denied(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::Denied, message)
    }
    /// Returns an [`Invalid`](ProviderErrorReason::Invalid) error.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::Invalid, message)
    }
    /// Returns an [`Unavailable`](ProviderErrorReason::Unavailable) error.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorReason::Unavailable, message)
    }
    /// Returns whether the error is retryable.
    pub fn is_retryable(&self) -> bool {
        self.reason.is_retryable()
    }

    /// Returns the transport failure carrying this error across the ABI.
    pub fn into_failure(self) -> crate::transport::Failure {
        let failure = crate::transport::Failure::failed(bounded_message(&self.message))
            .with_data(serde_json::json!({"reason": self.reason.as_str()}));
        if self.reason.is_retryable() {
            failure.retryable()
        } else {
            failure
        }
    }

    /// Returns the provider error a transport failure carries, if any.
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

/// An in-process state store construction. `storage_root` is the Host's
/// storage directory for this provider, when it has one; file-backed
/// providers resolve relative paths against it.
#[cfg(feature = "state-stores")]
#[derive(Debug, Clone)]
pub struct StateStoreRequest {
    /// The construction request.
    pub request: ProviderCreateRequest,
    /// The Host's storage directory for this provider, if it has one.
    pub storage_root: Option<std::path::PathBuf>,
}

/// A static-only state store factory (role `stateStore`). It is
/// registered through the same plugin definition as other providers but never
/// crosses the ABI: `ExportedPlugin::new` refuses it, and Host code links it
/// in process. Because the Host constructs the factory, it may hold Host
/// objects such as a shared memory budget.
#[cfg(feature = "state-stores")]
#[async_trait::async_trait]
pub trait StateStoreFactory: Send + Sync + 'static {
    /// Returns the factory's metadata, role `stateStore`.
    fn metadata(&self) -> ProviderFactoryMetadata;
    /// Validates a request beyond the published schema; pure, no I/O.
    fn validate(&self, _request: &StateStoreRequest) -> anyhow::Result<()> {
        Ok(())
    }
    /// The failures the committed data of a store of this `configuration`
    /// survives. Required: what the store provides follows from it
    /// ([`Self::declare`](trait.StateStoreFactory.html#method.declare)), so a
    /// store cannot claim less or more than its durability. Pure: it builds,
    /// opens and connects nothing.
    ///
    /// # Errors
    ///
    /// Returns a [`drasi_contracts::ConfigurationRefusal`] naming the setting
    /// for an invalid configuration.
    fn durability(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<drasi_core_types::interface::StorageDurability>;
    /// Creates a state store.
    ///
    /// # Errors
    ///
    /// Returns an error when the provider cannot be constructed.
    async fn create(
        &self,
        request: &StateStoreRequest,
    ) -> anyhow::Result<Arc<dyn drasi_core::graph::StateStore>>;
}

#[cfg(feature = "state-stores")]
impl dyn StateStoreFactory {
    /// What a store of this `configuration` provides, at itself: the two
    /// storage services, and `persistence` when its declared durability
    /// survives a process restart ([`drasi_contracts::state_store_claims`]).
    /// DrasiLib asks it when a configuration is checked, before the store
    /// exists; a temporary store never provides `persistence`.
    ///
    /// # Errors
    ///
    /// Returns the factory's refusal of the configuration.
    pub fn declare(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<Vec<drasi_contracts::Claim>> {
        Ok(drasi_contracts::state_store_claims(
            self.durability(configuration)?,
        ))
    }
}

/// One provider factory of a plugin definition.
#[derive(Clone)]
pub enum ProviderFactory {
    /// A secret store factory.
    SecretStore(Arc<dyn crate::providers::secret_store::SecretStoreFactory>),
    /// An identity provider factory.
    IdentityProvider(Arc<dyn crate::providers::identity::IdentityProviderFactory>),
    /// An in-process state store factory.
    #[cfg(feature = "state-stores")]
    StateStore(Arc<dyn StateStoreFactory>),
}

impl ProviderFactory {
    /// Returns the factory's metadata.
    pub fn metadata(&self) -> ProviderFactoryMetadata {
        match self {
            Self::SecretStore(factory) => factory.metadata(),
            Self::IdentityProvider(factory) => factory.metadata(),
            #[cfg(feature = "state-stores")]
            Self::StateStore(factory) => factory.metadata(),
        }
    }
    /// Returns the resource role of the factory's providers.
    pub fn role(&self) -> crate::metadata::ResourceRole {
        use crate::metadata::ResourceRole;
        match self {
            Self::SecretStore(_) => ResourceRole::SecretStore,
            Self::IdentityProvider(_) => ResourceRole::IdentityProvider,
            #[cfg(feature = "state-stores")]
            Self::StateStore(_) => ResourceRole::StateStore,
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

/// Encodes a provider creation request for the providers extension.
pub fn encode_create_request(request: &ProviderCreateRequest) -> anyhow::Result<Vec<u8>> {
    encode(request, crate::abi::providers::MAX_CREATE_BYTES)
}

/// Decodes a provider creation request of the providers extension.
pub fn decode_create_request(bytes: &[u8]) -> anyhow::Result<ProviderCreateRequest> {
    decode(bytes, crate::abi::providers::MAX_CREATE_BYTES)
}

/// Encodes provider factory metadata for the providers extension.
pub fn encode_metadata(metadata: &[ProviderFactoryMetadata]) -> anyhow::Result<Vec<u8>> {
    encode(&metadata, crate::abi::MAX_METADATA_BYTES)
}

/// Decodes provider factory metadata of the providers extension.
pub fn decode_metadata(bytes: &[u8]) -> anyhow::Result<Vec<ProviderFactoryMetadata>> {
    decode(bytes, crate::abi::MAX_METADATA_BYTES)
}
