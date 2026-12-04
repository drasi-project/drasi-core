// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! gRPC reaction plugin (`drasi.network/grpc-reaction`).
//!
//! Calls `drasi.v1.ChangeService/ProcessChanges` with ordered, typed graph
//! changes. A request completes (`Handled`) only when the receiver answers
//! `success=true` with an exact `items_processed` count. Every request carries
//! a stable `x-drasi-delivery-id` for receiver-side deduplication of retries
//! and replays. Plaintext, TLS and mutual TLS endpoints are supported; the
//! connection is lazy unless `requireConnectedAtStart` is set.
//!
//! Factory: [`GrpcReactionFactory`]. See `DESIGN.md` and `CONFIGURATION.md`
//! in this crate.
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
mod changes;
mod component;
pub mod config;
mod render;
mod transport;

use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, ReactionCompletion, ReactionOutputs,
};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

pub use config::{Compression, GrpcReactionConfig, OutputFormat, PermanentFailurePolicy};
pub use drasi_network_common::proto;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.network/grpc-reaction`.
pub const NETWORK_GRPC_REACTION: &str = "drasi.network/grpc-reaction";

/// Creates [`NETWORK_GRPC_REACTION`] reactions.
pub struct GrpcReactionFactory;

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
        vec![Arc::new(GrpcReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for GrpcReactionFactory {
    /// Describes unkeyed inputs: delivery is not keyed on producer identity.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        let config = GrpcReactionConfig::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        GrpcReactionConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            NETWORK_GRPC_REACTION,
            &GrpcReactionConfig::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            binds_inputs: true,
            management: true,
            update_modes: vec![
                ComponentUpdateMode::InPlace,
                ComponentUpdateMode::Restart,
                ComponentUpdateMode::Recreate,
            ],
            erases_owned_state: true,
            services: drasi_plugin_sdk::HostServices {
                reaction_batching: true,
                ..Default::default()
            },
            ..Capabilities::default()
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = GrpcReactionConfig::parse(request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.inputs, &config.outputs)?;
        Ok(Component::Reaction(Box::new(component::GrpcReaction::new(
            self.metadata().descriptor(request.id.clone())?,
            config,
            outputs,
        )?))
        .into())
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for GrpcReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

#[cfg(test)]
mod tests;
