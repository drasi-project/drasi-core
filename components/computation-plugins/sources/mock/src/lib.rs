// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Native mock source (`drasi.standard/mock`) and its bootstrap provider
//! (`drasi.standard/mock-bootstrap`).
//!
//! The source generates synthetic graph changes on a timer until it is
//! stopped: `counter` nodes, `generic` nodes with random values, or
//! `sensorReading` nodes that are inserted once and then updated, optionally
//! with a live `CONNECTED_TO` mesh between the sensors. It publishes the
//! data schema of its data type. The bootstrap provider emits ten
//! deterministic `Bootstrap` nodes in the namespace of the source it serves.
//! With the `test-support` feature, tests can inject their own changes (see
//! [`injection`]).
//!
//! The source is volatile: it owns no state, and a new object starts its
//! element IDs and sensors afresh. See `DESIGN.md` and `CONFIGURATION.md`.

mod bootstrap;
mod config;
mod generator;
#[cfg(any(test, feature = "test-support"))]
pub mod injection;
mod source;
#[cfg(test)]
mod tests;

pub use bootstrap::{
    bootstrap_changes, MockBootstrapFactory, MockBootstrapProvider, BOOTSTRAP_LABEL,
    MOCK_BOOTSTRAP, MOCK_BOOTSTRAP_EVENT_COUNT,
};
pub use config::{
    DataType, MockSourceConfig, DEFAULT_INTERVAL_MS, DEFAULT_SENSOR_COUNT, MAX_INTERVAL_MS,
    MAX_SENSOR_COUNT,
};
pub use generator::{
    schema, CONNECTED_TO, COUNTER_LABEL, GENERIC_LABEL, GENERIC_MESSAGE, SENSOR_LABEL,
};

use drasi_computation_contracts::{
    ComponentRole, ComponentUpdateMode, GraphChangeCodec, ImplementationIdentity, PipeRequirements,
    PortDescriptor, PortDirection, PortId,
};
use drasi_computation_plugin_sdk::{
    lifecycle::Assessment, Capabilities, Component, ComponentDescription, ConfigDetails,
    ControlSender, CreateRequest, CreatedComponent, Factory, FactoryMetadata, OutputDescription,
    PluginDefinition, ProgressPersistence, ServiceBindings, UpdatePlanner, UpdateRequest,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The source's implementation name.
pub const MOCK: &str = "drasi.standard/mock";
/// The source's output port.
pub const OUT_PORT: &str = "out";

/// Creates [`MOCK`] sources.
pub struct MockSourceFactory;

/// The plugin definition, for static registration
/// (`NativePlugin::from_definition`) or the dynamic export.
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
drasi_computation_plugin_sdk::export_computation_plugin!(plugin());

impl Factory for MockSourceFactory {
    /// Outputs carry no producer identity of their own unless published
    /// through a Host admission channel.
    fn describe(
        &self,
        request: &drasi_computation_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<ComponentDescription> {
        Ok(request.source_description(
            OutputDescription::UNTRACKED,
            ProgressPersistence::Undeclared,
        ))
    }

    fn configuration_details(&self) -> ConfigDetails {
        config::definition().details()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata {
            implementation: ImplementationIdentity::try_new(MOCK, "1").expect("constant"),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: config::definition().schema(),
            ports: vec![PortDescriptor::new(
                PortId::try_new(OUT_PORT).expect("constant"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: None,
            capabilities: Capabilities {
                // Only injection uses the control channel.
                control: cfg!(any(test, feature = "test-support")),
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace],
                // The mock owns no state; its erasing dispose is a no-op.
                erases_owned_state: true,
                ..Capabilities::default()
            },
        }
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let source = source::MockSource::new(
            self.metadata().descriptor(request.id.clone())?,
            request.configuration.clone(),
        )?;
        #[cfg(any(test, feature = "test-support"))]
        let control_handler = Some(Arc::new(source.control())
            as Arc<dyn drasi_computation_plugin_sdk::NativeControlHandler>);
        #[cfg(not(any(test, feature = "test-support")))]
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
