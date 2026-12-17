// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.secret-store/secrets-file`: a secret store that reads `NAME=value` lines
//! from a file at every request.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal};
use drasi_plugin_sdk::{
    ProviderCreateRequest, ProviderError, ProviderFactoryMetadata, ResourceRole, SecretStore,
    SecretStoreFactory, SecretValue,
};
use std::{sync::Arc, time::Duration};

pub(super) const SECRETS_FILE: &str = "stockroom.secret-store/secrets-file";

// ANCHOR: secrets-factory
pub(crate) struct SecretsFileFactory;

impl SecretStoreFactory for SecretsFileFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        use drasi_plugin_sdk::config::{Field, Schema, ValueType::String};
        let schema = Schema::new([Field::new(
            "path",
            String,
            true,
            "A file of `NAME=value` lines, read at every request.",
        )
        // The store holds no data of its own: a new file only rebuilds it.
        .change(ChangeClass::Runtime)]);
        // The role's kind lists come with it: every secret store provides `secrets`.
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(SECRETS_FILE),
            ResourceRole::SecretStore,
            1,
            &schema,
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        path(request).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(SecretsFile {
            path: path(request)?,
            read_timeout: READ_TIMEOUT,
        }))
    }
}

fn path(request: &ProviderCreateRequest) -> anyhow::Result<std::string::String> {
    let path = request.configuration["path"].as_str().unwrap_or_default();
    ConfigurationRefusal::ensure(!path.is_empty(), "path", "path must not be empty")?;
    Ok(path.to_owned())
}
// ANCHOR_END: secrets-factory

// ANCHOR: secrets-store
/// How long one read of the file may take: well inside the Host's 30-second
/// request deadline, so a stalled file system fails with this store's own
/// message.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

struct SecretsFile {
    path: String,
    /// `READ_TIMEOUT`, or a shorter bound in a test.
    read_timeout: Duration,
}

#[async_trait]
impl SecretStore for SecretsFile {
    /// Fails the store's construction when the file cannot be read, without
    /// quoting it.
    async fn open(&self) -> anyhow::Result<()> {
        self.read().await?;
        Ok(())
    }

    /// Reads the file again, so a changed value is used from the next
    /// request; the host caches nothing.
    async fn get_secret(&self, name: &str) -> Result<SecretValue, ProviderError> {
        let text = self.read().await?;
        let value = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim() == name)
            .map(|(_, value)| value.trim())
            .ok_or_else(|| ProviderError::not_found(format!("no secret {name} in the file")))?;
        SecretValue::new(value)
    }
}

impl SecretsFile {
    /// Reads the whole file within `read_timeout`. It changes nothing, so a
    /// request dropped at the Host's deadline leaves the store as it was.
    async fn read(&self) -> Result<std::string::String, ProviderError> {
        tokio::time::timeout(self.read_timeout, tokio::fs::read_to_string(&self.path))
            .await
            .map_err(|_| {
                ProviderError::unavailable(format!(
                    "reading {} took longer than {} ms",
                    self.path,
                    self.read_timeout.as_millis()
                ))
            })?
            .map_err(|error| {
                // Retryable: the file may appear or become readable.
                ProviderError::unavailable(format!("cannot read {}: {}", self.path, error.kind()))
            })
    }
}
// ANCHOR_END: secrets-store

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use drasi_plugin_sdk::ProviderErrorReason;

    /// A read that stalls, here on a named pipe that no one writes, fails
    /// `unavailable` at the store's own bound, and the abandoned read leaves
    /// the store serving the next request.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stalled_read_fails_within_its_bound() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let pipe = directory.path().join("secrets.env");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status()?;
        anyhow::ensure!(made.success(), "mkfifo failed");
        let store = SecretsFile {
            path: pipe.to_string_lossy().into_owned(),
            read_timeout: Duration::from_millis(200),
        };
        let Err(error) = store.get_secret("inventory-password").await else {
            anyhow::bail!("a stalled read succeeded");
        };
        anyhow::ensure!(
            error.reason == ProviderErrorReason::Unavailable,
            "{error:?}"
        );
        anyhow::ensure!(
            error.message.contains("took longer than 200 ms"),
            "{error:?}"
        );
        // Release the abandoned read: a writer meets the reader still waiting.
        drop(std::fs::OpenOptions::new().write(true).open(&pipe)?);
        std::fs::remove_file(&pipe)?;
        std::fs::write(&pipe, "inventory-password=stockroom-secret\n")?;
        let value = store.get_secret("inventory-password").await?;
        anyhow::ensure!(value.expose() == "stockroom-secret");
        Ok(())
    }
}
