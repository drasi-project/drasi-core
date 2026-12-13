// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Mock source (`drasi.standard/mock`) and its bootstrap provider
//! (`drasi.standard/mock-bootstrap`).
//!
//! The source generates synthetic graph changes on a timer until it is
//! stopped: `counter` nodes, `generic` nodes with random values, or
//! `sensorReading` nodes that are inserted once and then updated, optionally
//! with a live `CONNECTED_TO` mesh between the sensors. It publishes the
//! data schema of its data type. The bootstrap provider emits ten
//! deterministic `Bootstrap` nodes in the namespace of the source it serves.
//! The crate's own tests can inject their own changes (see `injection`).
//! Factories: [`MockSourceFactory`] and [`MockBootstrapFactory`].
//!
//! The source is volatile: it owns no state, and a new object starts its
//! element IDs and sensors afresh. See `DESIGN.md` and `CONFIGURATION.md` in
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
mod bootstrap;
mod component;
mod config;
mod generator;
#[cfg(test)]
mod injection;
#[cfg(test)]
mod tests;

pub use bootstrap::{
    bootstrap_changes, MockBootstrapFactory, MockBootstrapProvider, BOOTSTRAP_LABEL,
    MOCK_BOOTSTRAP_EVENT_COUNT, STANDARD_MOCK_BOOTSTRAP,
};
pub use config::{
    DataType, MockSourceConfig, DEFAULT_INTERVAL_MS, DEFAULT_SENSOR_COUNT, MAX_INTERVAL_MS,
    MAX_SENSOR_COUNT,
};
pub use generator::{
    schema, CONNECTED_TO, COUNTER_LABEL, GENERIC_LABEL, GENERIC_MESSAGE, SENSOR_LABEL,
};

use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    contracts::ComponentDescription, contracts::OutputDescription, contracts::ProgressPersistence,
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition, ServiceBindings,
    UpdatePlanner,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The source's factory kind.
pub const STANDARD_MOCK: &str = "drasi.standard/mock";
/// The source's output port.
pub const OUT_PORT: &str = "out";

/// Creates [`STANDARD_MOCK`] sources.
pub struct MockSourceFactory;

/// Returns the plugin definition, for static registration
/// (`PluginLibrary::from_definition`) or the dynamic export.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(MockSourceFactory)],
        vec![Arc::new(MockBootstrapFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for MockSourceFactory {
    /// Describes the output: it carries no producer identity of its own unless
    /// published through a Host admission channel.
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<ComponentDescription> {
        Ok(request.source_description(
            OutputDescription::UNTRACKED,
            ProgressPersistence::Undeclared,
        ))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(STANDARD_MOCK, &config::definition())
            .with_capabilities(Capabilities {
                // Only injection uses the control channel.
                control: cfg!(test),
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace],
                // The mock owns no state; its erasing dispose is a no-op.
                erases_owned_state: true,
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
    }

    fn validate(&self, request: &drasi_plugin_sdk::wire::ValidateRequest) -> anyhow::Result<()> {
        config::MockSourceConfig::parse(request.request.configuration.clone()).map(drop)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let source = component::MockSource::new(
            self.metadata().descriptor(request.id.clone())?,
            request.configuration.clone(),
        )?;
        #[cfg(test)]
        let control_handler =
            Some(Arc::new(source.control()) as Arc<dyn drasi_plugin_sdk::PluginControlHandler>);
        #[cfg(not(test))]
        let control_handler = None;
        Ok(CreatedComponent {
            component: Component::Source(Box::new(source)),
            control_handler,
        })
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
}

impl UpdatePlanner for MockSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        config::assess(request)
    }
}
