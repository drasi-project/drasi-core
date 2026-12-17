// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::contracts::{ConfigurationRefusal, FingerprintChange, KindCapabilities};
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
        FILE_KIND,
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
        .find(|metadata| metadata.implementation.name.as_ref() == FILE_KIND)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("the plugin publishes the file secret store"))?;
    assert_eq!(metadata.role, ResourceRole::SecretStore);
    assert_eq!(metadata.kind_capabilities, KindCapabilities::secret_store());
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
            implementation: drasi_plugin_sdk::implementation(FILE_KIND),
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
        FILE_KIND,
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
    let invalid =
        ProviderUnderTest::create(plugin()?, FILE_KIND, json!({"path": invalid_file.path()}))?;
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
        assert!(ProviderUnderTest::create(plugin()?, FILE_KIND, configuration).is_err());
    }
    Ok(())
}

macro_rules! reason {
    ($failure:expr) => {
        ProviderError::from_failure(&$failure).map(|error| error.reason)
    };
}

/// The file is read at every request: a value changed, added or removed on
/// disk is what the next request sees, with no rebuild.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_file_is_read_by_the_next_request() -> anyhow::Result<()> {
    let file = secrets_file(r#"{"db-password":"first"}"#)?;
    let store = ProviderUnderTest::create(plugin()?, FILE_KIND, json!({"path": file.path()}))?;
    store.open().await?;
    assert_eq!(store.secret("db-password").await?.expose(), "first");
    std::fs::write(
        file.path(),
        r#"{"db-password":"rotated","api-key":"added"}"#,
    )?;
    assert_eq!(store.secret("db-password").await?.expose(), "rotated");
    assert_eq!(store.secret("api-key").await?.expose(), "added");
    std::fs::write(file.path(), r#"{"api-key":"added"}"#)?;
    let failure = store.secret("db-password").await.unwrap_err();
    assert_eq!(reason!(failure), Some(ProviderErrorReason::NotFound));
    assert!(!failure.retryable);
    store.close().await?;
    Ok(())
}

/// A file that disappears, or whose content becomes unusable, fails the
/// request with its reason and without quoting the file; a repaired file
/// serves the next request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_failures_keep_their_reason_and_hide_the_file() -> anyhow::Result<()> {
    let file = secrets_file(r#"{"name":"kept-value"}"#)?;
    let store = ProviderUnderTest::create(plugin()?, FILE_KIND, json!({"path": file.path()}))?;
    store.open().await?;
    let path = file.path().to_owned();
    std::fs::remove_file(&path)?;
    let failure = store.secret("name").await.unwrap_err();
    assert_eq!(reason!(failure), Some(ProviderErrorReason::Unavailable));
    assert!(failure.retryable);
    assert!(failure.message.contains(&path.display().to_string()));
    let oversized = format!(
        r#"{{"name":"{}"}}"#,
        "x".repeat(usize::try_from(store::MAX_FILE_BYTES)?)
    );
    for content in [
        br#"{"name": 4242424242, "other": "hidden-value"}"#.to_vec(),
        br#"{"name": "hidden-value""#.to_vec(),
        b"{\"name\": \"hidden-\xff-value\"}".to_vec(),
        oversized.into_bytes(),
    ] {
        std::fs::write(&path, &content)?;
        let failure = store.secret("name").await.unwrap_err();
        assert_eq!(reason!(failure), Some(ProviderErrorReason::Invalid));
        assert!(!failure.retryable);
        for hidden in ["4242424242", "hidden-value", "hidden-", "xxxx"] {
            assert!(!failure.message.contains(hidden), "{}", failure.message);
        }
    }
    std::fs::write(&path, r#"{"name":"restored"}"#)?;
    assert_eq!(store.secret("name").await?.expose(), "restored");
    store.close().await?;
    Ok(())
}

/// A read that stalls (here a named pipe no one writes) fails `unavailable`
/// at the store's own timeout, inside the Host's request deadline, and the
/// abandoned read leaves the store serving the next request.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_read_fails_unavailable_within_its_timeout() -> anyhow::Result<()> {
    use drasi_plugin_sdk::SecretStore as _;
    assert!(store::READ_TIMEOUT < std::time::Duration::from_secs(30));
    let directory = tempfile::tempdir()?;
    let pipe = directory.path().join("secrets.json");
    anyhow::ensure!(std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()?
        .success());
    let store = store::FileSecretStore::with_read_timeout(
        pipe.clone(),
        std::time::Duration::from_millis(200),
    );
    let error = store.get_secret("name").await.unwrap_err();
    assert_eq!(error.reason, ProviderErrorReason::Unavailable);
    assert!(
        error.message.contains("took longer than 200 ms"),
        "{}",
        error.message
    );
    // Release the abandoned open: a writer meets the reader still waiting.
    drop(std::fs::OpenOptions::new().write(true).open(&pipe)?);
    std::fs::remove_file(&pipe)?;
    std::fs::write(&pipe, r#"{"name":"value"}"#)?;
    assert_eq!(store.get_secret("name").await?.expose(), "value");
    Ok(())
}
