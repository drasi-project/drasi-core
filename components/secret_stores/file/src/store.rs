// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The file secret store: one JSON file of names and string values, read
//! again at every request so a changed value is used by the next request.

use async_trait::async_trait;
use drasi_plugin_sdk::{ProviderError, SecretStore, SecretValue};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::io::AsyncReadExt;

/// The largest secrets file the secret store reads.
pub(crate) const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// How long one read of the file may take: well inside the Host's 30-second
/// request deadline, so a stalled file system fails with this store's own
/// message.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// A secret store over one JSON file. It keeps no values between requests.
pub(crate) struct FileSecretStore {
    path: PathBuf,
    read_timeout: Duration,
}

impl FileSecretStore {
    /// A secret store over `path`; nothing is read until [`SecretStore::open`].
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            read_timeout: READ_TIMEOUT,
        }
    }

    /// A secret store over `path` whose reads give up after `read_timeout`.
    #[cfg(test)]
    pub(crate) fn with_read_timeout(path: PathBuf, read_timeout: Duration) -> Self {
        Self { path, read_timeout }
    }

    /// Reads and parses the whole file. It changes no state, so a dropped
    /// read leaves the secret store as it was. A file that cannot be read in
    /// time is `unavailable`: it may appear or become readable. Content that
    /// is too large, or not a JSON object of strings, is `invalid`.
    async fn read(&self) -> Result<HashMap<String, String>, ProviderError> {
        let read = async {
            let mut content = Vec::new();
            tokio::fs::File::open(&self.path)
                .await?
                .take(MAX_FILE_BYTES + 1)
                .read_to_end(&mut content)
                .await?;
            Ok::<_, std::io::Error>(content)
        };
        let content = tokio::time::timeout(self.read_timeout, read)
            .await
            .map_err(|_| {
                ProviderError::unavailable(format!(
                    "reading secrets file {} took longer than {} ms",
                    self.path.display(),
                    self.read_timeout.as_millis()
                ))
            })?
            .map_err(|error| {
                ProviderError::unavailable(format!(
                    "cannot read secrets file {}: {}",
                    self.path.display(),
                    error.kind()
                ))
            })?;
        if content.len() as u64 > MAX_FILE_BYTES {
            return Err(ProviderError::invalid(format!(
                "secrets file {} is larger than {MAX_FILE_BYTES} bytes",
                self.path.display()
            )));
        }
        // The parser's message can quote the file; report only its position.
        serde_json::from_slice(&content).map_err(|error| {
            ProviderError::invalid(format!(
                "secrets file {} is not a JSON object of strings (line {}, column {})",
                self.path.display(),
                error.line(),
                error.column()
            ))
        })
    }
}

#[async_trait]
impl SecretStore for FileSecretStore {
    /// Checks that the file can be read and parsed, so a wrong path fails
    /// the secret store's construction. Nothing read is kept.
    async fn open(&self) -> anyhow::Result<()> {
        self.read().await?;
        Ok(())
    }

    /// Reads the file again and resolves `name` from what it holds now.
    async fn get_secret(&self, name: &str) -> Result<SecretValue, ProviderError> {
        let value = self.read().await?.remove(name).ok_or_else(|| {
            ProviderError::not_found(format!("secret {name} is not in the secrets file"))
        })?;
        SecretValue::new(value)
    }
}
