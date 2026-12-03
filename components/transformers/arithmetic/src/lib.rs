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

use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const STANDARD_ARITHMETIC: &str = "drasi.standard/arithmetic";

pub struct ArithmeticTransformerFactory;

pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(ArithmeticTransformerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for ArithmeticTransformerFactory {
    /// Outputs carry a new volatile producer identity on every construction.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        Ok(request.volatile_transformer())
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::configuration_definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_ARITHMETIC, &config::configuration_definition())
            .with_capabilities(Capabilities {
                transactional: true,
                // Outputs carry a producer identity that is new on every construction.
                ..Capabilities::default()
            })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::Transactional(Box::new(component::Arithmetic::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
            )?))
            .into(),
        )
    }
}
