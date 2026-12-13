// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SSE reaction plugin (`drasi.network/sse-reaction`, factory
//! [`SseReactionFactory`]).
//!
//! Serves volatile graph-change notifications to browsers over Server-Sent
//! Events, with optional output-snapshot reads. Inputs complete with
//! `Accepted`: a frame is broadcast to the subscribers connected at that
//! moment and is not retained. See `DESIGN.md` and `CONFIGURATION.md` in this
//! crate.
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
mod config;
mod render;
mod routing;

use anyhow::Result;
use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, ReactionCompletion, ReactionOutputs,
};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

pub use component::sse_payload;
pub use config::SseReactionConfig;
pub use routing::{SseExtension, SseRoute};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction's factory kind.
pub const NETWORK_SSE_REACTION: &str = "drasi.network/sse-reaction";

/// Creates [`NETWORK_SSE_REACTION`] reactions.
pub struct SseReactionFactory;

impl SseReactionFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        use drasi_plugin_sdk::contracts::RefusesSetting;
        let config = SseReactionConfig::parse(request.request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.request.inputs, &config.outputs)
            .at_setting("outputs")?;
        config.validate_outputs(&outputs).at_setting("routes")
    }
}

impl Factory for SseReactionFactory {
    /// Describes unkeyed inputs: delivery is not keyed on producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let config = SseReactionConfig::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        SseReactionConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            NETWORK_SSE_REACTION,
            &SseReactionConfig::definition(),
            ReactionCompletion::Accepted,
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
                output_snapshot_reads: true,
                ..Default::default()
            },
            ..Capabilities::default()
        })
    }
    fn create(
        &self,
        request: &CreateRequest,
        _: ControlSender,
        services: drasi_plugin_sdk::ServiceBindings,
    ) -> Result<CreatedComponent> {
        let snapshots = services.output_snapshots;
        let config = SseReactionConfig::parse(request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.inputs, &config.outputs)?;
        config.validate_outputs(&outputs)?;
        Ok(Component::Reaction(Box::new(component::SseReaction::new(
            self.metadata().descriptor(request.id.clone())?,
            config,
            outputs,
            snapshots,
        )?))
        .into())
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for SseReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        config::assess(request)
    }
}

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
        vec![Arc::new(SseReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
