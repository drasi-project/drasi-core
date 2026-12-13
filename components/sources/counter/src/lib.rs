// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Volatile counter source (`drasi.standard/counter`, factory
//! [`CounterSourceFactory`]).
//!
//! A finite example source: the Host pulls `count` inserts of `Counter`
//! nodes whose `value` is `start`, `start + step`, ..., optionally
//! `intervalMs` apart, and the source then reports the end of its output.
//! It owns no state, so a reconstructed source starts again from `start`. The
//! `drasi.counter.pause` and `drasi.counter.resume` custom controls hold and
//! release the output; `intervalMs` can be updated in place. See `README.md`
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
mod component;
mod config;

use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The source's factory kind.
pub const STANDARD_COUNTER: &str = "drasi.standard/counter";

/// Creates [`STANDARD_COUNTER`] sources.
pub struct CounterSourceFactory;

/// Returns the plugin definition, for static registration or the dynamic
/// export.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(CounterSourceFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for CounterSourceFactory {
    /// Describes an untracked output: it carries only source replay progress
    /// unless published through a Host admission channel.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        Ok(request.source_description(
            drasi_plugin_sdk::contracts::OutputDescription::UNTRACKED,
            drasi_plugin_sdk::contracts::ProgressPersistence::Undeclared,
        ))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(STANDARD_COUNTER, &config::definition())
            .with_capabilities(Capabilities {
                control: true,
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace],
                // Outputs carry source replay progress, not a producer identity of their
                // own (Host admission, when bound, publishes under its durable identity).
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
    }

    fn validate(&self, request: &drasi_plugin_sdk::wire::ValidateRequest) -> anyhow::Result<()> {
        config::Configuration::parse(request.request.configuration.clone()).map(drop)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let (counter, handler) = component::CounterSource::new(
            self.metadata().descriptor(request.id.clone())?,
            request.configuration.clone(),
        )?;
        Ok(CreatedComponent {
            component: Component::Source(Box::new(counter)),
            control_handler: Some(Arc::new(handler)),
        })
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for CounterSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::plan_update(request).map(Assessment::from)
    }
}
