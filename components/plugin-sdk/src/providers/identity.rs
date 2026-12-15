// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Identity providers (resource role `identityProvider`), credentials and the
//! on-demand credential service components use.
//!
//! The Host pushes credentials to a component at START (and an erasing
//! DISPOSE) when its factory declares `HostServices::activation_credentials`.
//! A factory that declares `HostServices::credentials` also receives a
//! [`CredentialService`] in its [`crate::ServiceBindings`] and can request
//! credentials with its own bounded context (for example an OAuth `scope`) at
//! any time during an activation, which is how long-running components
//! refresh expiring tokens.

pub use crate::abi::identity::{
    MAX_CREDENTIAL_FIELD_BYTES, MAX_CREDENTIAL_PAYLOAD_BYTES, MAX_PROPERTIES,
    MAX_PROPERTY_KEY_BYTES, MAX_PROPERTY_VALUE_BYTES,
};
use crate::{
    abi::{self, identity::HostCredentials, BorrowedBytes, OperationHandle},
    metadata::ProviderFactoryMetadata,
    providers::{ProviderCreateRequest, ProviderError, ProviderErrorReason},
    transport::{checked_table, take_status, Failure, OperationFuture},
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, sync::Arc};

/// Documented credential request properties. Other keys are passed through.
pub mod property {
    /// The port of the endpoint the credentials are for.
    pub const PORT: &str = "port";
    /// The scope the credentials are requested for.
    pub const SCOPE: &str = "scope";
    /// The resource the credentials are for.
    pub const RESOURCE: &str = "resource";
    /// The username the credentials are for.
    pub const USERNAME: &str = "username";
}

/// The bounded context of one credential request.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialRequest {
    /// The request's properties, by key.
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
}

impl CredentialRequest {
    /// Returns a request without properties.
    pub fn new() -> Self {
        Self::default()
    }
    /// Returns the request with a property set.
    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.properties.insert(key.into(), value.into());
        self
    }
    /// Returns a property's value, if set.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }

    /// Checks the request's bounds.
    ///
    /// # Errors
    ///
    /// Returns an error for too many properties, an invalid key or an invalid
    /// value.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.properties.len() <= MAX_PROPERTIES,
            "a credential request has at most {MAX_PROPERTIES} properties"
        );
        for (key, value) in &self.properties {
            anyhow::ensure!(
                !key.is_empty()
                    && key.len() <= MAX_PROPERTY_KEY_BYTES
                    && key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)),
                "invalid credential request property key"
            );
            anyhow::ensure!(
                value.len() <= MAX_PROPERTY_VALUE_BYTES && !value.chars().any(char::is_control),
                "invalid value for credential request property {key}"
            );
        }
        Ok(())
    }
}

impl fmt::Debug for CredentialRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialRequest")
            .field("properties", &self.properties.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Credentials from an identity provider. `Debug` never shows any field.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Credentials {
    /// A username and password.
    UsernamePassword {
        /// The username.
        username: String,
        /// The password.
        password: String,
    },
    /// A username and token.
    Token {
        /// The username.
        username: String,
        /// The token.
        token: String,
        /// Expiry as Unix milliseconds, when the provider knows it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<u64>,
    },
    /// A client certificate and key.
    Certificate {
        /// The PEM-encoded certificate.
        cert_pem: String,
        /// The PEM-encoded private key.
        key_pem: String,
        /// The username, if the destination also needs one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        username: Option<String>,
    },
}

impl Credentials {
    /// Returns the credential kind's name.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UsernamePassword { .. } => "usernamePassword",
            Self::Token { .. } => "token",
            Self::Certificate { .. } => "certificate",
        }
    }

    /// Checks the credentials' bounds.
    ///
    /// # Errors
    ///
    /// Returns an error for an oversized field or a certificate without a
    /// certificate or key.
    pub fn validate(&self) -> anyhow::Result<()> {
        let fields: [Option<&String>; 3] = match self {
            Self::UsernamePassword { username, password } => [Some(username), Some(password), None],
            Self::Token {
                username, token, ..
            } => [Some(username), Some(token), None],
            Self::Certificate {
                cert_pem,
                key_pem,
                username,
            } => [Some(cert_pem), Some(key_pem), username.as_ref()],
        };
        anyhow::ensure!(
            fields
                .iter()
                .flatten()
                .all(|field| field.len() <= MAX_CREDENTIAL_FIELD_BYTES),
            "credentials exceed the supported size"
        );
        if let Self::Certificate {
            cert_pem, key_pem, ..
        } = self
        {
            anyhow::ensure!(
                !cert_pem.is_empty() && !key_pem.is_empty(),
                "certificate credentials require a certificate and a key"
            );
        }
        Ok(())
    }

    /// Returns the username and secret of username/password or token
    /// credentials.
    ///
    /// # Errors
    ///
    /// Returns [`UnsupportedCredentials`] for certificates: a component
    /// without certificate support refuses them with this error.
    pub fn try_into_auth_pair(self) -> anyhow::Result<(String, String)> {
        match self {
            Self::UsernamePassword { username, password } => Ok((username, password)),
            Self::Token {
                username, token, ..
            } => Ok((username, token)),
            Self::Certificate { .. } => Err(UnsupportedCredentials {
                kind: "certificate",
            }
            .into()),
        }
    }
}

/// A component cannot use credentials of this kind. It carries no credential
/// material, so the SDK keeps its message when it redacts a failed START of a
/// credential-bound component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedCredentials {
    /// The credential kind's name.
    pub kind: &'static str,
}

impl fmt::Display for UnsupportedCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} credentials are not supported by this component",
            self.kind
        )
    }
}
impl std::error::Error for UnsupportedCredentials {}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct(match self {
            Self::UsernamePassword { .. } => "UsernamePassword",
            Self::Token { .. } => "Token",
            Self::Certificate { .. } => "Certificate",
        });
        match self {
            Self::Certificate { .. } => debug
                .field("certificate", &"[REDACTED]")
                .field("key", &"[REDACTED]"),
            _ => debug
                .field("username", &"[REDACTED]")
                .field("credential", &"[REDACTED]"),
        };
        if let Self::Token {
            expires_at_ms: Some(expiry),
            ..
        } = self
        {
            debug.field("expires_at_ms", expiry);
        }
        debug.finish()
    }
}

/// An identity provider: answers credential requests.
#[async_trait]
pub trait IdentityProvider: Send + Sync + 'static {
    /// Prepares the provider; optional, run once before any request.
    async fn open(&self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Returns credentials for one request. Providers own any caching and
    /// expiry.
    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> Result<Credentials, ProviderError>;
    /// Cleans up the provider; no request follows.
    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Constructs identity providers.
pub trait IdentityProviderFactory: Send + Sync + 'static {
    /// Returns the factory's metadata, role `identityProvider`.
    fn metadata(&self) -> ProviderFactoryMetadata;
    /// Validates a request beyond the published schema; pure, no I/O.
    fn validate(&self, _request: &ProviderCreateRequest) -> anyhow::Result<()> {
        Ok(())
    }
    /// Constructs a provider from its configuration only; no I/O, use
    /// [`IdentityProvider::open`].
    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>>;
}

/// Validates and encodes a credential request.
///
/// # Errors
///
/// Returns an error for an invalid or oversized request.
pub fn encode_request(request: &CredentialRequest) -> anyhow::Result<Vec<u8>> {
    request.validate()?;
    super::encode(request, abi::identity::MAX_REQUEST_BYTES)
}

/// Decodes and validates a credential request.
///
/// # Errors
///
/// Returns an error for malformed, oversized or invalid bytes.
pub fn decode_request(bytes: &[u8]) -> anyhow::Result<CredentialRequest> {
    let request: CredentialRequest = super::decode(bytes, abi::identity::MAX_REQUEST_BYTES)?;
    request.validate()?;
    Ok(request)
}

/// Validates and encodes credentials.
///
/// # Errors
///
/// Returns an error for invalid or oversized credentials.
pub fn encode_credentials(credentials: &Credentials) -> anyhow::Result<Vec<u8>> {
    credentials.validate()?;
    super::encode(credentials, MAX_CREDENTIAL_PAYLOAD_BYTES)
}

/// Decodes and validates credentials.
///
/// # Errors
///
/// Returns an error for malformed, oversized or invalid bytes.
pub fn decode_credentials(bytes: &[u8]) -> anyhow::Result<Credentials> {
    let credentials: Credentials = super::decode(bytes, MAX_CREDENTIAL_PAYLOAD_BYTES)?;
    credentials.validate()?;
    Ok(credentials)
}

/// Why an on-demand credential request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialErrorKind {
    /// Outside the component's activation.
    Closed,
    /// Too many requests in flight.
    Busy,
    /// The identity has no such credentials.
    NotFound,
    /// The identity provider refused the request.
    Denied,
    /// The request is invalid.
    Invalid,
    /// Temporarily unavailable, including a Host deadline.
    Unavailable,
    /// Any other failure.
    Failed,
}

/// An on-demand credential request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialError {
    /// Why it failed.
    pub kind: CredentialErrorKind,
    /// A message without credential material.
    pub message: String,
}

impl CredentialError {
    /// Returns whether the request may succeed if retried (busy or unavailable).
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.kind,
            CredentialErrorKind::Busy | CredentialErrorKind::Unavailable
        )
    }
    /// Returns the [`crate::contracts::FailureKind`] of a component failure this
    /// credential error causes: a missing, refused or invalid credential is
    /// an authentication failure; a busy or unavailable provider is transient.
    pub fn failure_kind(&self) -> Option<crate::contracts::FailureKind> {
        use crate::contracts::FailureKind;
        match self.kind {
            CredentialErrorKind::NotFound
            | CredentialErrorKind::Denied
            | CredentialErrorKind::Invalid => Some(FailureKind::Authentication),
            CredentialErrorKind::Busy | CredentialErrorKind::Unavailable => {
                Some(FailureKind::Transient)
            }
            CredentialErrorKind::Closed | CredentialErrorKind::Failed => None,
        }
    }
    fn invalid(error: anyhow::Error) -> Self {
        Self {
            kind: CredentialErrorKind::Invalid,
            message: format!("{error:#}"),
        }
    }
}

impl From<Failure> for CredentialError {
    fn from(failure: Failure) -> Self {
        let kind = match failure.code {
            abi::status::CLOSED => CredentialErrorKind::Closed,
            abi::status::BUSY => CredentialErrorKind::Busy,
            abi::status::INVALID_ARGUMENT => CredentialErrorKind::Invalid,
            _ => match ProviderError::from_failure(&failure).map(|error| error.reason) {
                Some(ProviderErrorReason::NotFound) => CredentialErrorKind::NotFound,
                Some(ProviderErrorReason::Denied) => CredentialErrorKind::Denied,
                Some(ProviderErrorReason::Invalid) => CredentialErrorKind::Invalid,
                Some(ProviderErrorReason::Unavailable) => CredentialErrorKind::Unavailable,
                None if failure.retryable => CredentialErrorKind::Unavailable,
                None => CredentialErrorKind::Failed,
            },
        };
        Self {
            kind,
            message: failure.message,
        }
    }
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "credential request failed ({:?}): {}",
            self.kind, self.message
        )
    }
}
impl std::error::Error for CredentialError {}

checked_table! {
    struct CheckedCredentials(HostCredentials) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        request: unsafe extern "C" fn(*mut std::ffi::c_void, abi::BorrowedBytes, *mut abi::OperationHandle) -> abi::Status,
    }
}

struct RetainedCredentials(CheckedCredentials);
// SAFETY: Only Host callbacks dereference the context; the service is thread-safe.
unsafe impl Send for RetainedCredentials {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedCredentials {}
impl Drop for RetainedCredentials {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

/// The Host's on-demand credential service for one component. Clone it
/// freely; it stays valid for the component's lifetime, but requests succeed
/// only during an activation (or an erasing dispose).
#[derive(Clone)]
pub struct CredentialService(Arc<RetainedCredentials>);

impl fmt::Debug for CredentialService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CredentialService")
    }
}

impl CredentialService {
    /// Binds the Host's credential table, retaining it.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The Host table must obey the credential service contract and remain
    /// callable until the retained capability is released.
    pub unsafe fn from_borrowed(raw: *const HostCredentials) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = CheckedCredentials::check(*unsafe { checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete credential service"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self(Arc::new(RetainedCredentials(raw))))
    }

    /// Requests credentials with a bounded context. The Host adds the bound
    /// identity resource's fixed context, which overrides any property the
    /// component supplies.
    pub async fn request(
        &self,
        request: CredentialRequest,
    ) -> Result<Credentials, CredentialError> {
        let operation = self.begin(&request)?;
        let reply = operation.await?;
        decode_credentials(&reply).map_err(CredentialError::invalid)
    }

    fn begin(&self, request: &CredentialRequest) -> Result<OperationFuture, CredentialError> {
        let bytes = encode_request(request).map_err(CredentialError::invalid)?;
        let table = &self.0 .0;
        let mut handle = OperationHandle {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        };
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status((table.request)(
                table.context,
                BorrowedBytes::new(&bytes),
                &mut handle,
            ))?;
            Ok(OperationFuture::new(handle)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_round_trip_redacted_and_bounded() -> anyhow::Result<()> {
        for credentials in [
            Credentials::UsernamePassword {
                username: "secret-user".into(),
                password: "secret-value".into(),
            },
            Credentials::Token {
                username: "secret-user".into(),
                token: "secret-value".into(),
                expires_at_ms: Some(7),
            },
            Credentials::Certificate {
                cert_pem: "secret-user".into(),
                key_pem: "secret-value".into(),
                username: Some("secret-user".into()),
            },
        ] {
            let debug = format!("{credentials:?}");
            assert!(!debug.contains("secret-user") && !debug.contains("secret-value"));
            assert_eq!(
                decode_credentials(&encode_credentials(&credentials)?)?,
                credentials
            );
        }
        let json = serde_json::to_value(Credentials::Certificate {
            cert_pem: "c".into(),
            key_pem: "k".into(),
            username: None,
        })?;
        assert_eq!(
            json,
            serde_json::json!({"kind":"certificate","certPem":"c","keyPem":"k"})
        );
        let token: Credentials =
            serde_json::from_value(serde_json::json!({"kind":"token","username":"u","token":"t"}))?;
        assert!(matches!(
            token,
            Credentials::Token {
                expires_at_ms: None,
                ..
            }
        ));
        assert!(Credentials::Token {
            username: String::new(),
            token: "x".repeat(MAX_CREDENTIAL_FIELD_BYTES + 1),
            expires_at_ms: None,
        }
        .validate()
        .is_err());
        assert!(Credentials::Certificate {
            cert_pem: String::new(),
            key_pem: "k".into(),
            username: None,
        }
        .validate()
        .is_err());
        assert!(Credentials::Certificate {
            cert_pem: "c".into(),
            key_pem: "k".into(),
            username: None,
        }
        .try_into_auth_pair()
        .is_err());
        Ok(())
    }

    #[test]
    fn credential_requests_are_bounded_and_redacted() -> anyhow::Result<()> {
        let request = CredentialRequest::new()
            .with(property::SCOPE, "secret-scope")
            .with("port", "5432");
        assert!(!format!("{request:?}").contains("secret-scope"));
        assert_eq!(decode_request(&encode_request(&request)?)?, request);
        let mut many = CredentialRequest::new();
        for index in 0..=MAX_PROPERTIES {
            many = many.with(format!("key{index}"), "v");
        }
        for invalid in [
            many,
            CredentialRequest::new().with("bad key", "v"),
            CredentialRequest::new().with("", "v"),
            CredentialRequest::new().with("k".repeat(MAX_PROPERTY_KEY_BYTES + 1), "v"),
            CredentialRequest::new().with("key", "x".repeat(MAX_PROPERTY_VALUE_BYTES + 1)),
            CredentialRequest::new().with("key", "line\nbreak"),
        ] {
            assert!(encode_request(&invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn provider_failures_map_to_credential_errors() {
        let closed = CredentialError::from(Failure::closed());
        assert_eq!(closed.kind, CredentialErrorKind::Closed);
        let busy = CredentialError::from(Failure::new(abi::status::BUSY, "busy"));
        assert!(busy.is_retryable());
        let denied = CredentialError::from(ProviderError::denied("no").into_failure());
        assert_eq!(denied.kind, CredentialErrorKind::Denied);
        assert!(!denied.is_retryable());
        let unavailable = CredentialError::from(ProviderError::unavailable("later").into_failure());
        assert!(unavailable.is_retryable());
    }
}
