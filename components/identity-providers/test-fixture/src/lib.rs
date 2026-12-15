// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Hermetic identity provider for tests (`drasi.identity-provider/test`, factory
//! [`TestIdentityFactory`]): fixed credentials of a configured kind,
//! optional failures and an echo of the request context. See `README.md` in
//! this crate.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{Capability, ChangeClass, Claim, KindCapabilities};
use drasi_plugin_sdk::{
    config::Field, config::Schema, config::ValueType, CredentialRequest, Credentials,
    IdentityProvider, IdentityProviderFactory, PluginDefinition, ProviderCreateRequest,
    ProviderError, ProviderErrorReason, ProviderFactory, ProviderFactoryMetadata, ResourceRole,
};
use serde_json::Value;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The provider's factory kind.
pub const TEST_IDENTITY: &str = "drasi.identity-provider/test";
/// The configuration version the factory accepts.
pub const CONFIGURATION_VERSION: u32 = 1;
/// The default `username` of returned credentials.
pub const TEST_USERNAME: &str = "test-user";
/// The password of `usernamePassword` credentials.
pub const TEST_PASSWORD: &str = "test-pass";
/// The token of `token` credentials.
pub const TEST_TOKEN: &str = "test-token";
/// The certificate (PEM) of `certificate` credentials.
pub const TEST_CERTIFICATE: &str =
    "-----BEGIN CERTIFICATE-----\nZHJhc2ktdGVzdA==\n-----END CERTIFICATE-----\n";
/// The private key (PEM) of `certificate` credentials.
pub const TEST_KEY: &str =
    "-----BEGIN PRIVATE KEY-----\nZHJhc2ktdGVzdA==\n-----END PRIVATE KEY-----\n";

static GET_CREDENTIALS_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Returns the number of requests served by every provider of this library
/// since the last reset.
#[no_mangle]
pub extern "C" fn drasi_test_identity_get_credentials_calls() -> usize {
    GET_CREDENTIALS_CALLS.load(Ordering::SeqCst)
}

/// Resets the request count of [`drasi_test_identity_get_credentials_calls`].
#[no_mangle]
pub extern "C" fn drasi_test_identity_reset() {
    GET_CREDENTIALS_CALLS.store(0, Ordering::SeqCst);
}

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![ProviderFactory::IdentityProvider(Arc::new(
            TestIdentityFactory,
        ))],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

const KINDS: [&str; 3] = ["usernamePassword", "token", "certificate"];
const REASONS: [&str; 4] = ["notFound", "denied", "invalid", "unavailable"];

/// The provider keeps no data, so a change of any setting builds it again
/// (`runtime`).
fn configuration() -> Schema {
    Schema::new([
        Field::new(
            "credentials",
            ValueType::String,
            false,
            "The kind of credentials returned: usernamePassword (password test-pass), token \
             (token test-token) or certificate (a fixed test certificate and key).",
        )
        .default(Value::from("usernamePassword"))
        .allowed(KINDS.map(Value::from))
        .change(ChangeClass::Runtime),
        Field::new(
            "username",
            ValueType::String,
            false,
            "The username of the returned credentials.",
        )
        .default(Value::from(TEST_USERNAME))
        .change(ChangeClass::Runtime),
        Field::new(
            "failWith",
            ValueType::String,
            false,
            "Fail every request with this provider failure reason instead.",
        )
        .allowed(REASONS.map(Value::from))
        .change(ChangeClass::Runtime),
        Field::new(
            "echoProperties",
            ValueType::Boolean,
            false,
            "Return the request properties and the provider's call number as JSON in the \
             password or token, so tests can observe the context and refreshes.",
        )
        .default(Value::from(false))
        .change(ChangeClass::Runtime),
    ])
}

/// Creates [`TEST_IDENTITY`] providers.
pub struct TestIdentityFactory;

impl IdentityProviderFactory for TestIdentityFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(TEST_IDENTITY),
            ResourceRole::IdentityProvider,
            CONFIGURATION_VERSION,
            &configuration(),
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Identity)),
        )
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>> {
        let configuration = &request.configuration;
        let text = |key: &str| configuration.get(key).and_then(Value::as_str);
        Ok(Arc::new(TestIdentityProvider {
            kind: text("credentials").unwrap_or("usernamePassword").into(),
            username: text("username").unwrap_or(TEST_USERNAME).into(),
            fail_with: text("failWith").and_then(ProviderErrorReason::parse),
            echo: configuration
                .get("echoProperties")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            calls: AtomicUsize::new(0),
        }))
    }
}

/// An identity provider returning the configured fixed credentials, or the
/// configured failure.
pub struct TestIdentityProvider {
    kind: String,
    username: String,
    fail_with: Option<ProviderErrorReason>,
    echo: bool,
    calls: AtomicUsize,
}

#[async_trait]
impl IdentityProvider for TestIdentityProvider {
    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> Result<Credentials, ProviderError> {
        GET_CREDENTIALS_CALLS.fetch_add(1, Ordering::SeqCst);
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(reason) = self.fail_with {
            return Err(ProviderError::new(reason, "configured test failure"));
        }
        let secret = |fixed: &str| {
            if self.echo {
                serde_json::json!({"properties": request.properties, "call": call}).to_string()
            } else {
                fixed.to_owned()
            }
        };
        Ok(match self.kind.as_str() {
            "token" => Credentials::Token {
                username: self.username.clone(),
                token: secret(TEST_TOKEN),
                expires_at_ms: None,
            },
            "certificate" => Credentials::Certificate {
                cert_pem: TEST_CERTIFICATE.into(),
                key_pem: TEST_KEY.into(),
                username: Some(self.username.clone()),
            },
            _ => Credentials::UsernamePassword {
                username: self.username.clone(),
                password: secret(TEST_PASSWORD),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::testing::{identity_conformance, ProviderUnderTest};
    use serde_json::json;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_credential_kind_passes_identity_conformance() -> anyhow::Result<()> {
        let request = CredentialRequest::new().with("hostname", "db.test");
        let password =
            identity_conformance(plugin()?, TEST_IDENTITY, json!({}), request.clone()).await?;
        assert_eq!(
            password.try_into_auth_pair()?,
            (TEST_USERNAME.into(), TEST_PASSWORD.into())
        );
        let token = identity_conformance(
            plugin()?,
            TEST_IDENTITY,
            json!({"credentials": "token", "username": "svc"}),
            request.clone(),
        )
        .await?;
        assert_eq!(
            token.try_into_auth_pair()?,
            ("svc".into(), TEST_TOKEN.into())
        );
        let certificate = identity_conformance(
            plugin()?,
            TEST_IDENTITY,
            json!({"credentials": "certificate"}),
            request,
        )
        .await?;
        assert!(matches!(certificate, Credentials::Certificate { .. }));
        Ok(())
    }

    /// Every provider obtains credentials, whatever it returns.
    #[test]
    fn every_provider_provides_identity() -> anyhow::Result<()> {
        let definition = plugin()?;
        let metadata = definition
            .provider_metadata()
            .iter()
            .find(|metadata| metadata.implementation.name.as_ref() == TEST_IDENTITY)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("the plugin publishes the test identity provider"))?;
        assert_eq!(metadata.role, ResourceRole::IdentityProvider);
        assert_eq!(
            metadata.kind_capabilities,
            KindCapabilities::new().with_provides(Claim::component(Capability::Identity))
        );
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())?;
        Ok(())
    }

    #[test]
    fn every_setting_rebuilds_the_provider() {
        use drasi_plugin_sdk::contracts::FingerprintChange;
        let metadata = TestIdentityFactory.metadata();
        let base = json!({
            "credentials": "token",
            "username": "a",
            "failWith": "denied",
            "echoProperties": false,
        });
        let before = metadata.fingerprints(&base, &[]);
        assert_eq!(metadata.fingerprints(&base, &[]), before);
        for (field, value) in [
            ("credentials", json!("certificate")),
            ("username", json!("b")),
            ("failWith", json!("invalid")),
            ("echoProperties", json!(true)),
        ] {
            let mut changed = base.clone();
            changed[field] = value;
            assert_eq!(
                metadata.fingerprints(&changed, &[]).change_from(&before),
                FingerprintChange::Runtime,
                "{field}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn echo_failures_and_configuration_bounds() -> anyhow::Result<()> {
        let echo = ProviderUnderTest::create(
            plugin()?,
            TEST_IDENTITY,
            json!({"credentials": "token", "echoProperties": true}),
        )?;
        echo.open().await?;
        for call in 1..=2 {
            let (_, token) = echo
                .credentials(&CredentialRequest::new().with("scope", "read"))
                .await?
                .try_into_auth_pair()?;
            let token: Value = serde_json::from_str(&token)?;
            assert_eq!(
                token,
                json!({"properties": {"scope": "read"}, "call": call})
            );
        }
        echo.close().await?;
        let failing = ProviderUnderTest::create(
            plugin()?,
            TEST_IDENTITY,
            json!({"failWith": "unavailable"}),
        )?;
        failing.open().await?;
        let failure = failing
            .credentials(&CredentialRequest::new())
            .await
            .unwrap_err();
        assert!(failure.retryable);
        for configuration in [
            json!({"credentials": "kerberos"}),
            json!({"failWith": "sometimes"}),
            json!({"unknown": true}),
        ] {
            assert!(ProviderUnderTest::create(plugin()?, TEST_IDENTITY, configuration).is_err());
        }
        Ok(())
    }
}
