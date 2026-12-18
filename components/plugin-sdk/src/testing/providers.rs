// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider conformance through the exported providers extension: the same
//! tables and operations a Host uses for a loaded library.

use crate::{
    __host::ExportedPlugin,
    abi::{
        self,
        providers::{operation, ProviderHandle},
        BorrowedBytes, OperationHandle, PluginHandle,
    },
    metadata::ProviderFactoryMetadata,
    providers::identity::{CredentialRequest, Credentials},
    providers::{ProviderCreateRequest, ProviderError, ProviderErrorReason, ProviderScope},
    transport::{checked_table, take_reply, take_status, Failure, OperationFuture},
    PluginDefinition, ResourceRole,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;

/// One provider created through an exported definition's ABI tables.
pub struct ProviderUnderTest {
    _export: ExportedPlugin,
    plugin: PluginHandle,
    handle: ProviderHandle,
    metadata: ProviderFactoryMetadata,
}

// SAFETY: The exported tables are thread-safe and pinned by `_export`.
unsafe impl Send for ProviderUnderTest {}

impl ProviderUnderTest {
    /// Exports `definition`, then validates and creates its provider `kind` with
    /// `configuration` through the providers extension. OPEN is not run.
    pub fn create(definition: PluginDefinition, kind: &str, configuration: Value) -> Result<Self> {
        let export = ExportedPlugin::new(definition)?;
        let mut plugin = PluginHandle::null();
        // SAFETY: `plugin` is a writable, empty handle slot owned by this function.
        unsafe { export.entry(&mut plugin)? };
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = *unsafe { checked_table(export.providers())? };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let metadata = crate::providers::decode_metadata(&unsafe {
            take_reply(table.factories.context("providers table")?(plugin.state))?
        })?;
        let index = metadata
            .iter()
            .position(|factory| factory.implementation.name.as_ref() == kind)
            .with_context(|| format!("provider {kind} is not published"))?;
        let metadata = metadata[index].clone();
        let request = encode(&ProviderCreateRequest {
            implementation: metadata.implementation.clone(),
            configuration_version: metadata.configuration_version,
            configuration,
            scope: ProviderScope {
                instance: "conformance".into(),
                graph: None,
                resource: "provider".into(),
            },
        })?;
        let index = u32::try_from(index)?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(table.validate.context("validate")?(
                plugin.state,
                index,
                BorrowedBytes::new(&request),
            ))?
        };
        let mut handle = ProviderHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(table.create.context("create")?(
                plugin.state,
                index,
                BorrowedBytes::new(&request),
                &mut handle,
            ))?
        };
        Ok(Self {
            _export: export,
            plugin,
            handle,
            metadata,
        })
    }

    /// Returns the provider factory's metadata.
    pub fn metadata(&self) -> &ProviderFactoryMetadata {
        &self.metadata
    }

    /// Begins one operation without awaiting it.
    pub fn begin(&self, code: u32, payload: &[u8]) -> Result<OperationFuture, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let vtable = unsafe { checked_table(self.handle.vtable)? };
        let mut operation = OperationHandle {
            state: std::ptr::null_mut(),
            vtable: std::ptr::null(),
        };
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status(vtable.begin.expect("provider begin")(
                self.handle.state,
                code,
                BorrowedBytes::new(payload),
                &mut operation,
            ))?;
            OperationFuture::new(operation)
        }
    }

    /// Runs one operation and returns its reply.
    ///
    /// # Errors
    ///
    /// Returns the provider's failure.
    pub async fn call(&self, code: u32, payload: &[u8]) -> Result<Vec<u8>, Failure> {
        Ok(self.begin(code, payload)?.await?.to_vec())
    }

    /// Opens the provider.
    ///
    /// # Errors
    ///
    /// Returns the provider's failure.
    pub async fn open(&self) -> Result<(), Failure> {
        self.call(operation::OPEN, &[]).await.map(|_| ())
    }

    /// Closes the provider.
    ///
    /// # Errors
    ///
    /// Returns the provider's failure.
    pub async fn close(&self) -> Result<(), Failure> {
        self.call(operation::CLOSE, &[]).await.map(|_| ())
    }

    /// Asks a secret store for the secret `name`.
    ///
    /// # Errors
    ///
    /// Returns the provider's failure, or a failure for an invalid name or reply.
    pub async fn secret(&self, name: &str) -> Result<crate::SecretValue, Failure> {
        let payload =
            crate::providers::secret_store::encode_request(name).map_err(Failure::from)?;
        let reply = self.call(operation::REQUEST, &payload).await?;
        crate::providers::secret_store::decode_reply(&reply).map_err(Failure::from)
    }

    /// Asks an identity provider for credentials.
    ///
    /// # Errors
    ///
    /// Returns the provider's failure, or a failure for an invalid request or
    /// reply.
    pub async fn credentials(&self, request: &CredentialRequest) -> Result<Credentials, Failure> {
        let payload = crate::providers::identity::encode_request(request).map_err(Failure::from)?;
        let reply = self.call(operation::REQUEST, &payload).await?;
        crate::providers::identity::decode_credentials(&reply).map_err(Failure::from)
    }
}

impl Drop for ProviderUnderTest {
    fn drop(&mut self) {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        if let Ok(vtable) = unsafe { checked_table(self.handle.vtable) } {
            if let Some(release) = vtable.release {
                // SAFETY: the callback table was validated when it was bound and its context
                // stays retained until release; the call follows the callback's ABI contract.
                unsafe { release(self.handle.state) };
            }
        }
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        if let Ok(vtable) = unsafe { checked_table(self.plugin.vtable) } {
            if let Some(release) = vtable.release {
                // SAFETY: the callback table was validated when it was bound and its context
                // stays retained until release; the call follows the callback's ABI contract.
                unsafe { release(self.plugin.state) };
            }
        }
    }
}

fn redacted_shape(credentials: &Credentials) -> Credentials {
    match credentials {
        Credentials::UsernamePassword { .. } => Credentials::UsernamePassword {
            username: String::new(),
            password: String::new(),
        },
        Credentials::Token { expires_at_ms, .. } => Credentials::Token {
            username: String::new(),
            token: String::new(),
            expires_at_ms: *expires_at_ms,
        },
        Credentials::Certificate { username, .. } => Credentials::Certificate {
            cert_pem: String::new(),
            key_pem: String::new(),
            username: username.as_ref().map(|_| String::new()),
        },
    }
}

fn encode(request: &ProviderCreateRequest) -> Result<Vec<u8>> {
    crate::providers::encode_create_request(request)
}

fn reason(failure: &Failure) -> Option<ProviderErrorReason> {
    ProviderError::from_failure(failure).map(|error| error.reason)
}

/// Runs the secret-store scenarios every store must pass: each case resolves
/// to its expected value or fails `notFound` (`None`), invalid names are
/// refused, concurrency is bounded by the declaration, failures never carry
/// a resolved value, and CLOSE ends every later request with CLOSED.
pub async fn secret_store_conformance(
    definition: PluginDefinition,
    kind: &str,
    configuration: Value,
    cases: &[(&str, Option<&str>)],
) -> Result<()> {
    let provider = ProviderUnderTest::create(definition, kind, configuration)?;
    ensure!(
        provider.metadata().role == ResourceRole::SecretStore,
        "{kind} is not a secret store"
    );
    crate::config::ensure_camel_case(&provider.metadata().configuration)?;
    provider.open().await?;
    ensure!(
        provider.open().await.is_err(),
        "a second OPEN must be refused"
    );
    for (name, expected) in cases {
        match (provider.secret(name).await, expected) {
            (Ok(value), Some(expected)) => {
                ensure!(
                    value.expose() == *expected,
                    "secret {name} has a wrong value"
                );
                ensure!(
                    !format!("{value:?}").contains(expected),
                    "secret values must be redacted"
                );
            }
            (Err(failure), None) => ensure!(
                reason(&failure) == Some(ProviderErrorReason::NotFound) && !failure.retryable,
                "a missing secret {name} must fail notFound, got {failure}"
            ),
            (Ok(_), None) => anyhow::bail!("secret {name} must not resolve"),
            (Err(failure), Some(_)) => anyhow::bail!("secret {name} failed: {failure}"),
        }
    }
    for (_, expected) in cases.iter().filter(|(_, value)| value.is_some()) {
        let expected = expected.expect("filtered");
        if let Err(failure) = provider.secret("conformance-missing-secret").await {
            ensure!(
                !failure.message.contains(expected),
                "a failure must not contain secret material"
            );
        }
    }
    let oversized = crate::providers::encode(
        &crate::providers::secret_store::SecretRequest {
            name: "n".repeat(crate::providers::secret_store::MAX_NAME_BYTES + 1),
        },
        abi::secret_store::MAX_REQUEST_BYTES * 2,
    )?;
    ensure!(
        provider.call(operation::REQUEST, &oversized).await.is_err(),
        "an oversized secret name must be refused"
    );
    let invalid = crate::providers::encode(
        &crate::providers::secret_store::SecretRequest {
            name: "bad\u{1}name".into(),
        },
        abi::secret_store::MAX_REQUEST_BYTES,
    )?;
    match provider.call(operation::REQUEST, &invalid).await {
        Err(failure) => ensure!(
            reason(&failure) == Some(ProviderErrorReason::Invalid),
            "an invalid secret name must fail invalid"
        ),
        Ok(_) => anyhow::bail!("an invalid secret name must be refused"),
    }
    let name = cases.first().map_or("conformance", |(name, _)| *name);
    let request = crate::providers::secret_store::encode_request(name)?;
    let mut pending = Vec::new();
    for _ in 0..provider.metadata().max_concurrency() {
        pending.push(provider.begin(operation::REQUEST, &request)?);
    }
    match provider.begin(operation::REQUEST, &request) {
        Err(failure) => ensure!(
            failure.code == abi::status::BUSY,
            "a request beyond the declared concurrency must fail BUSY"
        ),
        Ok(_) => anyhow::bail!("a request beyond the declared concurrency must fail BUSY"),
    }
    for operation in pending {
        let _ = operation.await;
    }
    provider.close().await?;
    match provider.secret(name).await {
        Err(failure) => ensure!(
            failure.code == abi::status::CLOSED,
            "a request after CLOSE must fail CLOSED"
        ),
        Ok(_) => anyhow::bail!("a request after CLOSE must fail CLOSED"),
    }
    Ok(())
}

/// Runs the identity scenarios every provider must pass for `request`: the
/// credentials are bounded and redacted, oversized requests are refused,
/// concurrency is bounded by the declaration and CLOSE ends every later
/// request with CLOSED. Returns the credentials.
pub async fn identity_conformance(
    definition: PluginDefinition,
    kind: &str,
    configuration: Value,
    request: CredentialRequest,
) -> Result<Credentials> {
    let provider = ProviderUnderTest::create(definition, kind, configuration)?;
    ensure!(
        provider.metadata().role == ResourceRole::IdentityProvider,
        "{kind} is not an identity provider"
    );
    crate::config::ensure_camel_case(&provider.metadata().configuration)?;
    provider.open().await?;
    let credentials = provider.credentials(&request).await?;
    credentials.validate()?;
    let debug = format!("{credentials:?}");
    let secrets: Vec<&str> = match &credentials {
        Credentials::UsernamePassword { username, password } => vec![username, password],
        Credentials::Token {
            username, token, ..
        } => vec![username, token],
        Credentials::Certificate {
            cert_pem, key_pem, ..
        } => vec![cert_pem, key_pem],
    };
    // A value that happens to occur in the redacted rendering itself (for
    // example "user") proves nothing.
    let placeholder = format!("{:?}", redacted_shape(&credentials));
    ensure!(
        secrets
            .iter()
            .filter(|value| !value.is_empty() && !placeholder.contains(*value))
            .all(|value| !debug.contains(*value)),
        "credentials must be redacted"
    );
    let mut oversized = CredentialRequest::new();
    for index in 0..=crate::providers::identity::MAX_PROPERTIES {
        oversized = oversized.with(format!("key{index}"), "value");
    }
    let payload = crate::providers::encode(&oversized, abi::identity::MAX_REQUEST_BYTES)?;
    ensure!(
        provider.call(operation::REQUEST, &payload).await.is_err(),
        "an oversized credential request must be refused"
    );
    let encoded = crate::providers::identity::encode_request(&request)?;
    let mut pending = Vec::new();
    for _ in 0..provider.metadata().max_concurrency() {
        pending.push(provider.begin(operation::REQUEST, &encoded)?);
    }
    match provider.begin(operation::REQUEST, &encoded) {
        Err(failure) => ensure!(
            failure.code == abi::status::BUSY,
            "a request beyond the declared concurrency must fail BUSY"
        ),
        Ok(_) => anyhow::bail!("a request beyond the declared concurrency must fail BUSY"),
    }
    for operation in pending {
        let _ = operation.await;
    }
    provider.close().await?;
    match provider.credentials(&request).await {
        Err(failure) => ensure!(
            failure.code == abi::status::CLOSED,
            "a request after CLOSE must fail CLOSED"
        ),
        Ok(_) => anyhow::bail!("a request after CLOSE must fail CLOSED"),
    }
    Ok(credentials)
}
