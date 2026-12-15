// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A mixed-integer/linear Continuous Optimizer. A declarative
//! model over the current input dataset is re-solved in the background when
//! inputs change; solution, status and scenario rows are emitted
//! incrementally. Factory: [`ContinuousOptimizerFactory`]
//! (`drasi.continuous-model/optimization`). See the crate README for the model and
//! its semantics.

#![deny(unused, missing_docs)]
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
mod model;
mod output;
mod worker;

use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec, OutputProgress, PortId};
use drasi_plugin_sdk::{
    wire::CreateRequest, Capabilities, Component, ControlSender, CreatedComponent, Factory,
    FactoryMetadata, PluginDefinition, ServiceBindings,
};
use std::sync::Arc;

use crate::config::OptimizationConfig;

/// Plugin library identity.
/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The continuous model's factory kind.
pub const STANDARD_OPTIMIZATION: &str = "drasi.continuous-model/optimization";

/// Constructs independent, initially empty Continuous Optimizers.
pub struct ContinuousOptimizerFactory;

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
        vec![Arc::new(ContinuousOptimizerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

/// The current solution `out` gives a new subscriber.
fn starting_state() -> drasi_plugin_sdk::contracts::Claim {
    drasi_plugin_sdk::contracts::Claim::output(
        drasi_plugin_sdk::contracts::Capability::StartingState,
        PortId::output(),
    )
}

impl ContinuousOptimizerFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<OptimizationConfig> {
        OptimizationConfig::parse(request.request.configuration.clone())
    }
}

impl Factory for ContinuousOptimizerFactory {
    /// Declares a volatile continuous model: outputs carry a new producer
    /// identity on every construction, and give a new subscriber the current
    /// solution. With the derived `bootstrap` setting it takes its inputs'
    /// current state at every start.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = self.check(request)?;
        Ok(request
            .volatile_continuous_model()
            .with_relations(
                drasi_plugin_sdk::contracts::ComponentDescription::undeclared()
                    .with_upstream_initial_state(config.bootstrap),
            )
            .providing(starting_state()))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        OptimizationConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STANDARD_OPTIMIZATION, &OptimizationConfig::definition())
            .with_capabilities(Capabilities {
                wakeups: true,
                bounded_bootstrap: Some(PortId::input()),
                bootstrap_optional: true,
                output_snapshots: vec![PortId::output()],
                output_progress: Some(OutputProgress::Origin),
                erases_owned_state: true,
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace],
                ..Capabilities::default()
            })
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
        let config = OptimizationConfig::parse(request.configuration.clone())?;
        Ok(
            Component::ContinuousModel(Box::new(component::ContinuousOptimizer::new(
                self.metadata().descriptor(request.id.clone())?,
                config,
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}
