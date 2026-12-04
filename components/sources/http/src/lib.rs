// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! HTTP source plugin (`drasi.network/http-source`).
//!
//! Accepts graph changes over HTTP: standard single-event and batch routes,
//! or configured webhook routes that map arbitrary payloads. Without an
//! admission binding, acceptance is volatile. With one, standard and webhook
//! routes commit through the source's own server-sequenced producer before
//! acknowledging, and the producer-session protocol provides idempotent
//! client-sequenced admission.
//!
//! The listener supports TLS (optionally mutual), bearer-token
//! authentication, per-client rate limiting and connection limits, and binds
//! loopback by default. Pause refuses new admissions; Stop honours `Drain`
//! and `Abort`; most settings can be updated in place or at a restart.
//!
//! Factory: [`HttpSourceFactory`]. See `DESIGN.md` and `CONFIGURATION.md` in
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
mod component;
pub mod config;
mod durable_http;
mod schema;
mod webhook;

use drasi_network_common::{durable, ingress, server, wire};
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

pub use config::HttpSourceConfig;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.network/http-source`.
pub const NETWORK_HTTP_SOURCE: &str = "drasi.network/http-source";

/// Creates [`NETWORK_HTTP_SOURCE`] sources.
pub struct HttpSourceFactory;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(HttpSourceFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for HttpSourceFactory {
    /// Describes the output: it carries a new volatile producer identity per
    /// construction unless published through a Host admission channel.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        Ok(request.source_description(
            drasi_plugin_sdk::contracts::OutputDescription::VOLATILE,
            drasi_plugin_sdk::contracts::ProgressPersistence::Volatile,
        ))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        HttpSourceConfig::definition()
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(NETWORK_HTTP_SOURCE, &HttpSourceConfig::definition())
            .with_capabilities(Capabilities {
                management: true,
                update_modes: vec![
                    ComponentUpdateMode::InPlace,
                    ComponentUpdateMode::Restart,
                    ComponentUpdateMode::Recreate,
                ],
                erases_owned_state: true,
                // Outputs carry a producer identity that is new on every construction
                // (Host admission, when bound, publishes under its durable identity instead).
                services: drasi_plugin_sdk::HostServices {
                    source_admission: true,
                    ..Default::default()
                },
                ..Capabilities::default()
            })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let admission = services.admission;
        Ok(Component::Source(Box::new(component::HttpSource::new(
            self.metadata().descriptor(request.id.clone())?,
            HttpSourceConfig::from_value(request.configuration.clone())?,
            request.scope.as_ref(),
            admission,
        )?))
        .into())
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for HttpSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

#[cfg(test)]
mod tests;
