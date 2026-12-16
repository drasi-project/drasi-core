// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::contracts::{ConfigurationRefusal, FingerprintChange};
use drasi_plugin_sdk::testing::{secret_store_conformance, ProviderUnderTest};
use drasi_plugin_sdk::{ProviderError, ProviderErrorReason, ProviderScope};
use serde_json::json;

fn secrets_file(content: &str) -> anyhow::Result<tempfile::NamedTempFile> {
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), content)?;
    Ok(file)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_store_passes_secret_store_conformance() -> anyhow::Result<()> {
    let file = secrets_file(r#"{"db-password":"s3cret","api":"{\"key\":1}"}"#)?;
    secret_store_conformance(
        plugin()?,
        FILE_SECRET_STORE,
        json!({"path": file.path()}),
        &[
            ("db-password", Some("s3cret")),
            ("api", Some("{\"key\":1}")),
            ("absent", None),
        ],
    )
    .await
}

/// Every file secret store resolves secret references, whatever its file.
#[test]
fn every_store_provides_secrets() -> anyhow::Result<()> {
    let definition = plugin()?;
    let metadata = definition
        .provider_metadata()
        .iter()
        .find(|metadata| metadata.implementation.name.as_ref() == FILE_SECRET_STORE)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("the plugin publishes the file secret store"))?;
    assert_eq!(metadata.role, ResourceRole::SecretStore);
    assert_eq!(
        metadata.kind_capabilities,
        KindCapabilities::new().with_provides(Claim::component(Capability::Secrets))
    );
    metadata
        .kind_capabilities
        .validate(&metadata.kind_sites())?;
    Ok(())
}

/// The secret store keeps no data: a new file builds it again (`runtime`).
#[test]
fn a_new_path_rebuilds_the_store() {
    let metadata = FileSecretStoreFactory.metadata();
    let before = metadata.fingerprints(&json!({"path": "a.json"}), &[]);
    assert_eq!(
        metadata.fingerprints(&json!({"path": "a.json"}), &[]),
        before
    );
    assert_eq!(
        metadata
            .fingerprints(&json!({"path": "b.json"}), &[])
            .change_from(&before),
        FingerprintChange::Runtime
    );
}

#[test]
fn refusals_name_the_path() {
    for configuration in [json!({}), json!({"path": " "})] {
        let request = ProviderCreateRequest {
            implementation: drasi_plugin_sdk::implementation(FILE_SECRET_STORE),
            configuration_version: CONFIGURATION_VERSION,
            configuration: configuration.clone(),
            scope: ProviderScope {
                instance: "instance".into(),
                graph: None,
                resource: "secrets".into(),
            },
        };
        let error = FileSecretStoreFactory.validate(&request).unwrap_err();
        assert_eq!(
            ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
            Some("path"),
            "{configuration}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreadable_or_invalid_files_fail_open_without_their_content() -> anyhow::Result<()> {
    let missing = ProviderUnderTest::create(
        plugin()?,
        FILE_SECRET_STORE,
        json!({"path": "/nonexistent/drasi-secrets.json"}),
    )?;
    let failure = missing.open().await.unwrap_err();
    assert!(failure.retryable);
    assert_eq!(
        ProviderError::from_failure(&failure).map(|error| error.reason),
        Some(ProviderErrorReason::Unavailable)
    );
    // The JSON parser's own message would quote the number.
    let invalid_file = secrets_file(r#"{"name": 4242424242, "other": "hidden-value"}"#)?;
    let invalid = ProviderUnderTest::create(
        plugin()?,
        FILE_SECRET_STORE,
        json!({"path": invalid_file.path()}),
    )?;
    let failure = invalid.open().await.unwrap_err();
    assert!(!failure.message.contains("4242424242") && !failure.message.contains("hidden-value"));
    assert_eq!(
        ProviderError::from_failure(&failure).map(|error| error.reason),
        Some(ProviderErrorReason::Invalid)
    );
    for configuration in [
        json!({}),
        json!({"path": ""}),
        json!({"path": "a", "extra": 1}),
    ] {
        assert!(ProviderUnderTest::create(plugin()?, FILE_SECRET_STORE, configuration).is_err());
    }
    Ok(())
}
