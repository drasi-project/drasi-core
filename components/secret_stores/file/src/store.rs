// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The file secret store: one JSON file of names and string values, read
//! once at `open` and kept in memory until the secret store is dropped.

use async_trait::async_trait;
use drasi_plugin_sdk::{ProviderError, SecretStore, SecretValue};
use std::{collections::HashMap, path::PathBuf};

/// A secret store over one JSON file. It has no `Debug`: it holds the
/// resolved values.
pub(crate) struct FileSecretStore {
    path: PathBuf,
    secrets: tokio::sync::OnceCell<HashMap<String, String>>,
}

impl FileSecretStore {
    /// A secret store over `path`; nothing is read until [`SecretStore::open`].
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            secrets: tokio::sync::OnceCell::new(),
        }
    }
}

#[async_trait]
impl SecretStore for FileSecretStore {
    /// Reads and parses the file. An unreadable file is `unavailable`: it may
    /// appear or become readable. Content that is not a JSON object of
    /// strings is `invalid`.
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
        // The parser's message can quote the file; report only its position.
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
            .map_err(|_| ProviderError::invalid("the file secret store is already open"))?;
        Ok(())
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
