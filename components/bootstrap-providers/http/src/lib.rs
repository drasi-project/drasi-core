// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! HTTP bootstrap provider (`drasi.bootstrap-provider/http`, factory
//! [`HttpBootstrapFactory`]).
//!
//! Reads a REST API's paged JSON (or XML, YAML or text) responses and maps
//! each item to graph elements with templates, in the namespace and stream
//! of the source whose bootstrap input it is connected to. Each query's
//! declared labels narrow the configured `nodeLabels`/`relationLabels`. The
//! provider is quiescent and unpaired; it retries throttled and failed
//! requests and fails a snapshot rather than report a partial one as
//! complete. See `README.md` in this crate.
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
pub mod rest;
pub(crate) mod snapshot;
#[cfg(test)]
mod tests;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ElementNamespace, HostSourceProgress,
    PluginBootstrapProvider, PluginDefinition, SubscriberScope,
};
use std::sync::Arc;

pub use config::{definition, HttpBootstrapConfig};
pub use snapshot::HttpBootstrapProvider;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The provider's factory kind.
pub const NETWORK_HTTP_BOOTSTRAP: &str = "drasi.bootstrap-provider/http";

/// Creates [`NETWORK_HTTP_BOOTSTRAP`] providers.
pub struct HttpBootstrapFactory;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![Arc::new(HttpBootstrapFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl BootstrapFactory for HttpBootstrapFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata::new(NETWORK_HTTP_BOOTSTRAP, &config::definition())
    }

    /// Describes a quiescent, unpaired provider in the namespace of the source it is
    /// connected to.
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        HttpBootstrapConfig::from_value(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> Result<PluginBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "HTTP bootstrap does not establish a persistent source boundary"
        );
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        let scope = SubscriberScope::of_request(request, "HTTP bootstrap")?;
        let mut provider = HttpBootstrapProvider::new(
            HttpBootstrapConfig::from_value(&request.configuration)?,
            session.served()?.clone(),
            session.labels.clone(),
        )?;
        provider.subscriber_scope = Some(scope);
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(provider)))
    }
}
