// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! File secret store (`drasi.secret-store/file`, factory
//! [`FileSecretStoreFactory`]): a JSON object mapping secret names to string
//! values, read once when the secret store opens and kept in memory. See
//! `README.md` in this crate.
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

mod config;
mod store;
#[cfg(test)]
mod tests;

use config::FileSecretStoreConfig;
use drasi_plugin_sdk::contracts::{Capability, Claim, KindCapabilities};
use drasi_plugin_sdk::{
    PluginDefinition, ProviderCreateRequest, ProviderFactory, ProviderFactoryMetadata,
    ResourceRole, SecretStore, SecretStoreFactory,
};
use std::sync::Arc;
use store::FileSecretStore;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The secret store's kind.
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

/// Creates [`FILE_SECRET_STORE`] secret stores.
pub struct FileSecretStoreFactory;

impl SecretStoreFactory for FileSecretStoreFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(FILE_SECRET_STORE),
            ResourceRole::SecretStore,
            CONFIGURATION_VERSION,
            &config::definition(),
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Secrets)),
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        FileSecretStoreConfig::parse(request).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        let config = FileSecretStoreConfig::parse(request)?;
        Ok(Arc::new(FileSecretStore::new(config.path)))
    }
}
