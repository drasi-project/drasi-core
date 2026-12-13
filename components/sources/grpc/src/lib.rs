// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! gRPC source plugin (`drasi.network/grpc-source`).
//!
//! Serves the published `drasi.v1.SourceService` (`SubmitEvent`, bidirectional
//! `StreamEvents`, `HealthCheck`) and the durable producer-session protocol
//! `drasi.admission.v1.AdmissionService`. Without an admission binding,
//! acceptance is volatile; with one, `SourceService` calls commit through the
//! source's own server-sequenced producer before acknowledging.
//!
//! The listener supports TLS (optionally mutual), bearer-token
//! authentication on every RPC, per-client rate limiting, connection and
//! stream limits, and binds loopback by default. Pause refuses new
//! admissions; Stop honours `Drain` and `Abort`.
//!
//! Factory: [`GrpcSourceFactory`]. See `DESIGN.md` and `CONFIGURATION.md` in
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
mod durable_grpc;

use drasi_network_common::{durable, ingress, wire};
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Component, ControlSender,
    CreatedComponent, Factory, FactoryMetadata, PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

pub use config::GrpcSourceConfig;
/// The gRPC wire contracts the source serves.
pub mod proto {
    pub use drasi_grpc_common::source;
    /// The generated `drasi.admission.v1` producer-session protocol.
    #[allow(missing_docs)]
    pub mod admission {
        tonic::include_proto!("drasi.admission.v1");
    }
}

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.network/grpc-source`.
pub const NETWORK_GRPC_SOURCE: &str = "drasi.network/grpc-source";

/// Creates [`NETWORK_GRPC_SOURCE`] sources.
pub struct GrpcSourceFactory;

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
        vec![Arc::new(GrpcSourceFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl GrpcSourceFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        GrpcSourceConfig::from_value(request.request.configuration.clone())?.validate_exposure()
    }
}

impl Factory for GrpcSourceFactory {
    /// Describes the output: it carries a new volatile producer identity per
    /// construction unless published through a Host admission channel.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.source_declaration(request.volatile_outputs()))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        GrpcSourceConfig::definition()
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(NETWORK_GRPC_SOURCE, &GrpcSourceConfig::definition())
            .with_capabilities(ingress::source_capabilities())
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::volatile_source())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let admission = services.admission;
        Ok(Component::Source(Box::new(component::GrpcSource::new(
            self.metadata().descriptor(request.id.clone())?,
            GrpcSourceConfig::from_value(request.configuration.clone())?,
            request.scope.as_ref(),
            admission,
        )?))
        .into())
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for GrpcSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

#[cfg(test)]
mod tests;
