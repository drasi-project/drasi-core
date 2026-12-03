// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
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

use drasi_plugin_sdk::contracts::{GraphChangeCodec, ReactionCompletion};
use drasi_plugin_sdk::{
    wire::CreateRequest, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginDefinition,
};
use std::sync::Arc;

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const STANDARD_CAPTURE: &str = "drasi.standard/capture";

pub struct CaptureReactionFactory;

pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(CaptureReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for CaptureReactionFactory {
    /// Inputs do not key delivery on producer identity.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        let configuration = config::Configuration::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(configuration.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::configuration_definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            STANDARD_CAPTURE,
            &config::configuration_definition(),
            ReactionCompletion::Handled,
        )
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(Component::Reaction(Box::new(component::Capture::new(
            self.metadata().descriptor(request.id.clone())?,
            request.configuration.clone(),
        )?))
        .into())
    }
}
