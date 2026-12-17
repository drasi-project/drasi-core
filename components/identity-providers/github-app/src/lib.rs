// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! GitHub App identity provider (`drasi.identity-provider/github-app`, factory
//! [`GitHubAppIdentityProviderFactory`]): issues the installation tokens of a
//! GitHub App to the components bound to it, such as the GitHub source and
//! Agent Activator's GitHub reaction.
//!
//! A request names what it needs in its properties: `resource` is a
//! repository (`owner/name`), and the provider returns a token of the App's
//! installation there that reaches that repository only, or an owner, whose
//! token reaches the owner's repositories in `repositories` (the whole
//! installation when they include `owner/*` or are empty); `scope: app` asks
//! for the App's own JWT, which only a provider configured with
//! `appJwt: true` gives (reading the App's webhook delivery log needs it).
//! `hostname`, when present, must be the configured API's host. The provider
//! finds each installation once, and keeps each token until five minutes
//! before it expires; the Host caches nothing. See `README.md` and
//! `CONFIGURATION.md` in this crate.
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

use config::GitHubAppIdentityProviderConfig;
use drasi_plugin_sdk::{
    IdentityProvider, IdentityProviderFactory, PluginDefinition, ProviderCreateRequest,
    ProviderFactory, ProviderFactoryMetadata, ResourceRole,
};
use provider::GitHubAppIdentityProvider;
use std::{sync::Arc, time::Duration};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The provider's factory kind.
pub const GITHUB_APP_KIND: &str = "drasi.identity-provider/github-app";
/// The configuration version the factory accepts.
pub const CONFIGURATION_VERSION: u32 = 1;
/// The username of returned tokens, as Git expects for installation tokens.
pub const TOKEN_USERNAME: &str = "x-access-token";
/// How long one call to GitHub may take. A request makes at most four in a
/// row: an owner's installation is looked up as an organization and then as
/// a user before its token is issued, and when GitHub no longer knows a
/// cached installation the lookup is made once more.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(6);
/// How long issuing one request's token may take, waiting for another
/// request renewing the same token included. It ends a request as
/// `unavailable`, with the provider's own message, before the Host's
/// 30-second deadline.
pub const REQUEST_BUDGET: Duration = Duration::from_secs(25);

// Four calls in a row fit in a request's budget, and the budget ends well
// before the Host's 30-second deadline.
const _: () = assert!(
    CALL_TIMEOUT.as_secs() * 4 <= REQUEST_BUDGET.as_secs() && REQUEST_BUDGET.as_secs() < 30
);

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
            GitHubAppIdentityProviderFactory,
        ))],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

/// Creates [`GITHUB_APP_KIND`] providers.
pub struct GitHubAppIdentityProviderFactory;

impl IdentityProviderFactory for GitHubAppIdentityProviderFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(GITHUB_APP_KIND),
            ResourceRole::IdentityProvider,
            CONFIGURATION_VERSION,
            &config::definition(),
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        GitHubAppIdentityProviderConfig::from_value(&request.configuration).map(drop)
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>> {
        Ok(Arc::new(GitHubAppIdentityProvider::new(
            GitHubAppIdentityProviderConfig::from_value(&request.configuration)?,
            &request.scope.resource,
            CALL_TIMEOUT,
        )?))
    }
}
