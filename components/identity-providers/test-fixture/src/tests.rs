// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::config::{TestIdentityProviderConfig, FAILURE_REASONS};
use drasi_plugin_sdk::contracts::ConfigurationRefusal;
use drasi_plugin_sdk::testing::{identity_conformance, ProviderUnderTest};
use drasi_plugin_sdk::{CredentialRequest, Credentials, ProviderError, ProviderErrorReason};
use serde_json::{json, Value};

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
    assert_eq!(
        certificate,
        Credentials::Certificate {
            cert_pem: TEST_CERTIFICATE.into(),
            key_pem: TEST_KEY.into(),
            username: Some(TEST_USERNAME.into()),
        }
    );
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
    let metadata = TestIdentityProviderFactory.metadata();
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

/// The parser's defaults are the published ones.
#[test]
fn published_defaults_are_the_parsers() -> anyhow::Result<()> {
    let metadata = TestIdentityProviderFactory.metadata();
    let defaults: serde_json::Map<String, Value> = metadata
        .details
        .fields
        .iter()
        .filter_map(|(key, details)| Some((key.clone(), details.default.clone()?)))
        .collect();
    assert_eq!(
        TestIdentityProviderConfig::parse(&Value::Object(defaults))?,
        TestIdentityProviderConfig::parse(&json!({}))?
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn echo_returns_the_context_and_call_number() -> anyhow::Result<()> {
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
    Ok(())
}

/// Each configured failure crosses the ABI with its reason, only
/// `unavailable` is retryable, and the message carries no credential.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_failures_keep_their_reason() -> anyhow::Result<()> {
    for reason in FAILURE_REASONS {
        let failing = ProviderUnderTest::create(
            plugin()?,
            TEST_IDENTITY,
            json!({"failWith": reason.as_str()}),
        )?;
        failing.open().await?;
        let failure = failing
            .credentials(&CredentialRequest::new())
            .await
            .unwrap_err();
        let error = ProviderError::from_failure(&failure)
            .ok_or_else(|| anyhow::anyhow!("{reason} carries no provider reason"))?;
        assert_eq!(error.reason, reason);
        assert_eq!(
            failure.retryable,
            reason == ProviderErrorReason::Unavailable
        );
        for secret in [TEST_PASSWORD, TEST_TOKEN, TEST_KEY] {
            assert!(!failure.message.contains(secret), "{reason}");
        }
        failing.close().await?;
    }
    Ok(())
}

#[test]
fn unsupported_configurations_are_refused() -> anyhow::Result<()> {
    for configuration in [
        json!({"credentials": "kerberos"}),
        json!({"failWith": "sometimes"}),
        json!({"echoProperties": "yes"}),
        json!({"unknown": true}),
    ] {
        assert!(
            ProviderUnderTest::create(plugin()?, TEST_IDENTITY, configuration.clone()).is_err(),
            "{configuration}"
        );
    }
    let refusal =
        TestIdentityProviderConfig::parse(&json!({"credentials": "kerberos"})).unwrap_err();
    assert_eq!(
        ConfigurationRefusal::of(&refusal).and_then(|refusal| refusal.field.as_deref()),
        Some("credentials")
    );
    assert!(!format!("{refusal:#}").contains("kerberos"));
    Ok(())
}
