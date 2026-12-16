// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The test identity provider: fixed credentials, or a fixed failure, for
//! every request.

use crate::config::{CredentialForm, TestIdentityProviderConfig};
use crate::{GET_CREDENTIALS_CALLS, TEST_CERTIFICATE, TEST_KEY, TEST_PASSWORD, TEST_TOKEN};
use async_trait::async_trait;
use drasi_plugin_sdk::{CredentialRequest, Credentials, IdentityProvider, ProviderError};
use std::sync::atomic::{AtomicUsize, Ordering};

/// An identity provider returning the configured fixed credentials for any
/// destination, or the configured failure. It talks to no issuer, so it
/// needs no `open` or `close`.
pub(crate) struct TestIdentityProvider {
    config: TestIdentityProviderConfig,
    calls: AtomicUsize,
}

impl TestIdentityProvider {
    pub(crate) fn new(config: TestIdentityProviderConfig) -> Self {
        Self {
            config,
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl IdentityProvider for TestIdentityProvider {
    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> Result<Credentials, ProviderError> {
        GET_CREDENTIALS_CALLS.fetch_add(1, Ordering::SeqCst);
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(reason) = self.config.fail_with {
            return Err(ProviderError::new(reason, "configured test failure"));
        }
        let secret = |fixed: &str| {
            if self.config.echo_properties {
                serde_json::json!({"properties": request.properties, "call": call}).to_string()
            } else {
                fixed.to_owned()
            }
        };
        let username = self.config.username.clone();
        Ok(match self.config.credentials {
            CredentialForm::UsernamePassword => Credentials::UsernamePassword {
                username,
                password: secret(TEST_PASSWORD),
            },
            CredentialForm::Token => Credentials::Token {
                username,
                token: secret(TEST_TOKEN),
                expires_at_ms: None,
            },
            CredentialForm::Certificate => Credentials::Certificate {
                cert_pem: TEST_CERTIFICATE.into(),
                key_pem: TEST_KEY.into(),
                username: Some(username),
            },
        })
    }
}
