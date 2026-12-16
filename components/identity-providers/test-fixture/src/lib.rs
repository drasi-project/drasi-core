// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Hermetic identity provider for tests (`drasi.identity-provider/test`, factory
//! [`TestIdentityProviderFactory`]): fixed credentials of a configured kind,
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
mod config;
mod provider;
#[cfg(test)]
mod tests;

use config::TestIdentityProviderConfig;
use drasi_plugin_sdk::contracts::{Capability, Claim, KindCapabilities};
use drasi_plugin_sdk::{
    IdentityProvider, IdentityProviderFactory, PluginDefinition, ProviderCreateRequest,
    ProviderFactory, ProviderFactoryMetadata, ResourceRole,
};
use provider::TestIdentityProvider;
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

/// Returns the number of requests served by every provider this crate has
/// created in the calling process. A test compares two readings; a
/// dynamically loaded copy of the library keeps its own count.
pub fn drasi_test_identity_get_credentials_calls() -> usize {
    GET_CREDENTIALS_CALLS.load(Ordering::SeqCst)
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
            TestIdentityProviderFactory,
        ))],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

/// Creates [`TEST_IDENTITY`] providers.
pub struct TestIdentityProviderFactory;

impl IdentityProviderFactory for TestIdentityProviderFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(TEST_IDENTITY),
            ResourceRole::IdentityProvider,
            CONFIGURATION_VERSION,
            &config::definition(),
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Identity)),
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        TestIdentityProviderConfig::parse(&request.configuration).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>> {
        Ok(Arc::new(TestIdentityProvider::new(
            TestIdentityProviderConfig::parse(&request.configuration)?,
        )))
    }
}
