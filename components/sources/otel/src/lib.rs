// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! OpenTelemetry source plugin (`drasi.network/otel-source`).
//!
//! Receives OpenTelemetry Protocol (OTLP) exports over gRPC and/or HTTP
//! (binary protobuf) and projects an allowlisted subset into a live service
//! graph: `Service` nodes keyed by the resource's `service.name`, current
//! `Metric` values (`REPORTS`), service dependencies from spans
//! (`DEPENDS_ON`), recent error `LogEvent`s (`EMITS`) and `Heartbeat`s.
//! Dependencies and log events expire after a time-to-live measured from
//! receipt; cardinality caps bound every unbounded category.
//!
//! This is a correlation input, not a telemetry backend. Without an
//! `admission` binding, ingress is volatile: an acknowledged export has been
//! admitted to the source's bounded queue, not persisted. With one, each
//! admitted export is committed to the Host's admission journal and the
//! projection state persists with it. The listeners support TLS (optionally
//! mutual), bearer-token authentication, per-client rate limiting and
//! connection limits, and bind loopback by default. Pause refuses exports and
//! defers expiry; Stop honours `Drain` and `Abort`.
//!
//! Factory: [`OtelSourceFactory`]. See `DESIGN.md` and `CONFIGURATION.md` in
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
mod engine;
mod grpc;
mod http;
pub mod otlp;
mod projection;
mod state;

use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Component, ControlSender,
    CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

pub use config::OtelSourceConfig;
pub use engine::CounterSnapshot;
pub use otlp::proto;
pub use projection::{SOURCE_ORIGIN_ATTRIBUTE, SOURCE_ORIGIN_DERIVED};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.network/otel-source`.
pub const NETWORK_OTEL_SOURCE: &str = "drasi.network/otel-source";

/// Creates [`NETWORK_OTEL_SOURCE`] sources.
pub struct OtelSourceFactory;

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
        vec![Arc::new(OtelSourceFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl OtelSourceFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        OtelSourceConfig::from_value(request.request.configuration.clone())?.validate_exposure()
    }
}

impl Factory for OtelSourceFactory {
    /// Describes the output. Without an `admission` binding, outputs carry a
    /// volatile producer identity that is new on every construction. With one,
    /// the graph derives durable acceptance and replay from the bound journal.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.source_declaration(request.volatile_outputs()))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        OtelSourceConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(NETWORK_OTEL_SOURCE, &OtelSourceConfig::definition())
            .with_capabilities({
                let mut capabilities = drasi_network_common::ingress::source_capabilities();
                capabilities.services.component_state = true;
                capabilities
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
            .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::volatile_source())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(Component::Source(Box::new(component::OtelSource::new(
            self.metadata().descriptor(request.id.clone())?,
            OtelSourceConfig::from_value(request.configuration.clone())?,
            request.scope.as_ref(),
            services.admission,
            services.state,
        )?))
        .into())
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for OtelSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

#[cfg(test)]
mod tests;
