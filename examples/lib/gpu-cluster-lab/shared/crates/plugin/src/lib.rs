// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GPU Cluster Lab's telemetry simulator, a continuous model.
//!
//! It reads the fleet's database rows and the policy decisions from its
//! input, simulates the GPUs running the saved placement plan, and emits a
//! report per GPU on that GPU's interval, the state of every replica's
//! execution, how far the saved plan is applied, and timeline events.
//!
//! The rows of a saved plan (`gpu_plan_assignments`) and the `fleet_state`
//! row that names its version must reach the simulator in one input
//! envelope, as the database commits them in one transaction; the `adapter`
//! module, which offers the plan to the simulation, says why.
//! Factory: [`TelemetrySimulatorContinuousModelFactory`]
//! (`gpu-lab.continuous-model/telemetry-simulator`).

#![deny(unused, missing_docs)]
#![warn(unreachable_pub)]
// No panics in library code; test code is exempt.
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
mod adapter;
mod component;
mod config;
mod output;
mod rows;
mod schedule;
#[cfg(test)]
mod tests;
mod wake;

use component::TelemetrySimulatorContinuousModel;
use config::TelemetrySimulatorContinuousModelConfig;

use drasi_plugin_sdk::contracts::definition::RecordNamespace;
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ComponentDescription, GraphChangeCodec, IdentityGrade, InstanceDeclaration,
    OutputProgress, PortId,
};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The continuous model's factory kind.
pub const TELEMETRY_SIMULATOR: &str = "gpu-lab.continuous-model/telemetry-simulator";

/// The current records `out` gives a new subscriber.
fn starting_state() -> Claim {
    Claim::output(Capability::StartingState, PortId::output())
}

/// Constructs independent, initially empty telemetry simulators.
pub struct TelemetrySimulatorContinuousModelFactory;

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
        vec![Arc::new(TelemetrySimulatorContinuousModelFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl Factory for TelemetrySimulatorContinuousModelFactory {
    /// Declares a volatile continuous model: outputs carry a new producer
    /// identity on every construction and give a new subscriber the current
    /// records, and the model starts from its inputs' current rows when the
    /// graph has them.
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        let config =
            TelemetrySimulatorContinuousModelConfig::parse(request.request.configuration.clone())?;
        let relations =
            ComponentDescription::undeclared().with_upstream_initial_state(config.bootstrap);
        Ok(InstanceDeclaration::new(relations)
            .providing_on_outputs(
                &request.descriptor,
                Capability::OutputIdentity(IdentityGrade::Volatile),
            )
            .providing(starting_state()))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        TelemetrySimulatorContinuousModelConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(
            TELEMETRY_SIMULATOR,
            &TelemetrySimulatorContinuousModelConfig::definition(),
        )
        .with_capabilities(Capabilities {
            wakeups: true,
            output_snapshots: vec![PortId::output()],
            output_progress: Some(OutputProgress::Origin),
            erases_owned_state: true,
            bounded_bootstrap: Some(PortId::input()),
            bootstrap_optional: true,
            ..Capabilities::default()
        })
        .with_record_namespace(RecordNamespace::ComponentId)
        .with_kind_capabilities(
            drasi_plugin_sdk::wire::kind_lists::volatile_continuous_model()
                .with_provides(starting_state()),
        )
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = TelemetrySimulatorContinuousModelConfig::parse(request.configuration.clone())?;
        Ok(
            Component::ContinuousModel(Box::new(TelemetrySimulatorContinuousModel::new(
                self.metadata().descriptor(request.id.clone())?,
                config,
                request.scope.as_ref(),
            )))
            .into(),
        )
    }
}
