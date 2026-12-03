// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Secret stores (provider category `secretStore`). A store resolves one
//! named secret at a time; there is deliberately no listing. The Host binds a
//! store as a secret-store resource, so component configuration references
//! such as `secret:db-password` resolve through it.
//!
//! A store's own configuration may use only environment references: it is
//! constructed before, and independently of, every other secret store.

pub use crate::abi::secret_store::{MAX_NAME_BYTES, MAX_VALUE_BYTES};
use crate::{
    metadata::ProviderFactoryMetadata,
    providers::{ProviderCreateRequest, ProviderError},
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};

/// A resolved secret. It has no `Display`, and `Debug` never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretValue(String);

impl SecretValue {
    /// Wraps a secret value.
    ///
    /// # Errors
    ///
    /// Returns an invalid-request error for a value over [`MAX_VALUE_BYTES`].
    pub fn new(value: impl Into<String>) -> Result<Self, ProviderError> {
        let value = value.into();
        if value.len() > MAX_VALUE_BYTES {
            return Err(ProviderError::invalid(format!(
                "secret value exceeds {MAX_VALUE_BYTES} bytes"
            )));
        }
        Ok(Self(value))
    }
    /// Returns the secret in clear text.
    pub fn expose(&self) -> &str {
        &self.0
    }
    /// Returns the secret in clear text, consuming the wrapper.
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue([REDACTED])")
    }
}

/// Checks a secret name: 1..=[`MAX_NAME_BYTES`] bytes of UTF-8 without
/// control characters.
///
/// # Errors
///
/// Returns an invalid-request error for any other name.
pub fn validate_name(name: &str) -> Result<(), ProviderError> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        return Err(ProviderError::invalid(format!(
            "secret names are 1..={MAX_NAME_BYTES} bytes without control characters"
        )));
    }
    Ok(())
}

/// A secret store: resolves named secrets.
#[async_trait]
pub trait SecretStore: Send + Sync + 'static {
    /// Optional readiness, such as reading a file or connecting. Runs once
    /// before any request.
    async fn open(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Resolves one secret. Concurrent calls are allowed up to the factory's
    /// declared concurrency.
    async fn get_secret(&self, name: &str) -> Result<SecretValue, ProviderError>;
    /// Final cleanup; no request follows.
    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Constructs secret stores from their configuration.
pub trait SecretStoreFactory: Send + Sync + 'static {
    /// Returns the factory's metadata, of category `secretStore`.
    fn metadata(&self) -> ProviderFactoryMetadata;
    /// Validates a request beyond the published schema; pure, no I/O.
    fn validate(&self, _request: &ProviderCreateRequest) -> anyhow::Result<()> {
        Ok(())
    }
    /// Configuration-only constructor. No I/O; use `SecretStore::open`.
    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>>;
}

/// A secret-store REQUEST payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretRequest {
    /// The secret's name.
    pub name: String,
}

/// A successful secret-store REQUEST reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretReply {
    /// The resolved secret.
    pub value: SecretValue,
}

/// Encodes a request for the secret `name`.
///
/// # Errors
///
/// Returns an error for an invalid name.
pub fn encode_request(name: &str) -> anyhow::Result<Vec<u8>> {
    validate_name(name)?;
    super::encode(
        &SecretRequest { name: name.into() },
        crate::abi::secret_store::MAX_REQUEST_BYTES,
    )
}

/// Decodes a request written by [`encode_request`].
///
/// # Errors
///
/// Returns an error for malformed bytes or an invalid name.
pub fn decode_request(bytes: &[u8]) -> anyhow::Result<SecretRequest> {
    let request: SecretRequest = super::decode(bytes, crate::abi::secret_store::MAX_REQUEST_BYTES)?;
    validate_name(&request.name)?;
    Ok(request)
}

/// Encodes a reply carrying a resolved secret.
///
/// # Errors
///
/// Returns an error when the reply is too large.
pub fn encode_reply(value: SecretValue) -> anyhow::Result<Vec<u8>> {
    super::encode(
        &SecretReply { value },
        crate::abi::secret_store::MAX_REPLY_BYTES,
    )
}

/// Decodes a reply written by [`encode_reply`].
///
/// # Errors
///
/// Returns an error for malformed bytes or an oversized value.
pub fn decode_reply(bytes: &[u8]) -> anyhow::Result<SecretValue> {
    let reply: SecretReply = super::decode(bytes, crate::abi::secret_store::MAX_REPLY_BYTES)?;
    SecretValue::new(reply.value.into_inner()).map_err(anyhow::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_values_and_names_are_bounded_and_redacted() -> anyhow::Result<()> {
        let value = SecretValue::new("very-secret")?;
        assert!(!format!("{value:?}").contains("very-secret"));
        assert_eq!(decode_reply(&encode_reply(value.clone())?)?, value);
        assert!(SecretValue::new("x".repeat(MAX_VALUE_BYTES + 1)).is_err());
        assert_eq!(decode_request(&encode_request("db")?)?.name, "db");
        for name in ["", "bad\nname", &"n".repeat(MAX_NAME_BYTES + 1)] {
            assert!(encode_request(name).is_err());
        }
        let forged = crate::providers::encode(
            &SecretRequest {
                name: "\u{7}".into(),
            },
            4096,
        )?;
        assert!(decode_request(&forged).is_err());
        Ok(())
    }
}
