// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! File secret store (`drasi.secret-store/file`, factory
//! [`FileSecretStoreFactory`]): a JSON object mapping secret names to string
//! values, read once when the store opens and kept in memory. See `README.md`
//! in this crate.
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
use drasi_plugin_sdk::contracts::{
    Capability, ChangeClass, Claim, ConfigurationRefusal, KindCapabilities,
};
use drasi_plugin_sdk::{
    config::Field, config::Schema, config::ValueType, PluginDefinition, ProviderCategory,
    ProviderCreateRequest, ProviderError, ProviderFactory, ProviderFactoryMetadata, SecretStore,
    SecretStoreFactory, SecretValue,
};
use std::{collections::HashMap, path::PathBuf, sync::Arc};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The provider's factory kind.
pub const FILE_SECRET_STORE: &str = "drasi.secret-store/file";
/// The configuration version the factory accepts.
pub const CONFIGURATION_VERSION: u32 = 1;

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
        vec![ProviderFactory::SecretStore(Arc::new(
            FileSecretStoreFactory,
        ))],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

fn configuration() -> Schema {
    Schema::new([Field::new(
        "path",
        ValueType::String,
        true,
        "Path of a JSON file whose top-level object maps secret names to string values. \
         The file is read once, when the store opens. A change builds the store again.",
    )
    .change(ChangeClass::Runtime)])
}

/// Creates [`FILE_SECRET_STORE`] secret stores.
pub struct FileSecretStoreFactory;

impl SecretStoreFactory for FileSecretStoreFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(FILE_SECRET_STORE),
            ProviderCategory::SecretStore,
            CONFIGURATION_VERSION,
            &configuration(),
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Secrets)),
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        path(request).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(FileSecretStore {
            path: path(request)?,
            secrets: tokio::sync::OnceCell::new(),
        }))
    }
}

fn path(request: &ProviderCreateRequest) -> anyhow::Result<PathBuf> {
    let path = request.configuration["path"]
        .as_str()
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| {
            ConfigurationRefusal::at("path", "the file secret store requires a nonempty path")
        })?;
    Ok(PathBuf::from(path))
}

/// A secret store over one JSON file of secret names and string values.
pub struct FileSecretStore {
    path: PathBuf,
    secrets: tokio::sync::OnceCell<HashMap<String, String>>,
}

#[async_trait]
impl SecretStore for FileSecretStore {
    async fn open(&self) -> anyhow::Result<()> {
        let content = tokio::fs::read_to_string(&self.path)
            .await
            .map_err(|error| {
                ProviderError::unavailable(format!(
                    "cannot read secrets file {}: {}",
                    self.path.display(),
                    error.kind()
                ))
            })?;
        // The parser's position-only message never quotes the file.
        let secrets: HashMap<String, String> = serde_json::from_str(&content).map_err(|error| {
            ProviderError::invalid(format!(
                "secrets file {} is not a JSON object of strings (line {}, column {})",
                self.path.display(),
                error.line(),
                error.column()
            ))
        })?;
        self.secrets
            .set(secrets)
            .map_err(|_| anyhow::anyhow!("the file secret store is already open"))
    }

    async fn get_secret(&self, name: &str) -> Result<SecretValue, ProviderError> {
        let secrets = self
            .secrets
            .get()
            .ok_or_else(|| ProviderError::unavailable("the file secret store is not open"))?;
        let value = secrets.get(name).ok_or_else(|| {
            ProviderError::not_found(format!("secret {name} is not in the secrets file"))
        })?;
        SecretValue::new(value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::testing::{secret_store_conformance, ProviderUnderTest};
    use drasi_plugin_sdk::ProviderErrorReason;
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

    /// Every store resolves secret references, whatever its file.
    #[test]
    fn every_store_provides_secrets() -> anyhow::Result<()> {
        let definition = plugin()?;
        let metadata = definition
            .provider_metadata()
            .iter()
            .find(|metadata| metadata.implementation.name.as_ref() == FILE_SECRET_STORE)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("the plugin publishes the file secret store"))?;
        assert_eq!(metadata.category, ProviderCategory::SecretStore);
        assert_eq!(
            metadata.kind_capabilities,
            KindCapabilities::new().with_provides(Claim::component(Capability::Secrets))
        );
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())?;
        Ok(())
    }

    /// The store keeps no data: a new file builds it again (`runtime`).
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
            drasi_plugin_sdk::contracts::FingerprintChange::Runtime
        );
    }

    #[test]
    fn refusals_name_the_path() {
        for configuration in [json!({}), json!({"path": " "})] {
            let request = ProviderCreateRequest {
                implementation: drasi_plugin_sdk::implementation(FILE_SECRET_STORE),
                configuration_version: CONFIGURATION_VERSION,
                configuration: configuration.clone(),
                scope: drasi_plugin_sdk::ProviderScope {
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
        let invalid_file = secrets_file(r#"{"name": 42, "other": "hidden-value"}"#)?;
        let invalid = ProviderUnderTest::create(
            plugin()?,
            FILE_SECRET_STORE,
            json!({"path": invalid_file.path()}),
        )?;
        let failure = invalid.open().await.unwrap_err();
        assert!(!failure.message.contains("hidden-value"));
        assert_eq!(
            ProviderError::from_failure(&failure).map(|error| error.reason),
            Some(ProviderErrorReason::Invalid)
        );
        for configuration in [
            json!({}),
            json!({"path": ""}),
            json!({"path": "a", "extra": 1}),
        ] {
            assert!(
                ProviderUnderTest::create(plugin()?, FILE_SECRET_STORE, configuration).is_err()
            );
        }
        Ok(())
    }
}
