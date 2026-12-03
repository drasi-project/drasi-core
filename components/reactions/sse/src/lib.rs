// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi.network/sse-reaction`: a ComputationGraph reaction that serves
//! volatile graph-change notifications to browsers over Server-Sent Events,
//! with optional output-snapshot reads. See DESIGN.md and CONFIGURATION.md.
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
        clippy::undocumented_unsafe_blocks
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

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const NETWORK_SSE_REACTION: &str = "drasi.network/sse-reaction";

pub struct SseReactionFactory;

impl Factory for SseReactionFactory {
    /// Inputs do not key delivery on producer identity.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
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
