// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.secret-store/secrets-file`: a secret store that reads `NAME=value` lines
//! from a file at every request.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    Capability, ChangeClass, Claim, ConfigurationRefusal, KindCapabilities,
};
use drasi_plugin_sdk::{
    ProviderCreateRequest, ProviderError, ProviderFactoryMetadata, ResourceRole, SecretStore,
    SecretStoreFactory, SecretValue,
};
use std::sync::Arc;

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
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(SECRETS_FILE),
            ResourceRole::SecretStore,
            1,
            &schema,
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Secrets)),
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        path(request).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(SecretsFile {
            path: path(request)?,
        }))
    }
}

fn path(request: &ProviderCreateRequest) -> anyhow::Result<std::string::String> {
    let path = request.configuration["path"].as_str().unwrap_or_default();
    ConfigurationRefusal::ensure(!path.is_empty(), "path", "path must not be empty")?;
    Ok(path.to_owned())
}
// ANCHOR_END: secrets-factory

struct SecretsFile {
    path: String,
}

// ANCHOR: secrets-store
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
    async fn read(&self) -> Result<std::string::String, ProviderError> {
        tokio::fs::read_to_string(&self.path)
            .await
            .map_err(|error| {
                // Retryable: the file may appear or become readable.
                ProviderError::unavailable(format!("cannot read {}: {}", self.path, error.kind()))
            })
    }
}
// ANCHOR_END: secrets-store
