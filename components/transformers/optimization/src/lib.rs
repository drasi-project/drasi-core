// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A mixed-integer/linear optimization transformer. A declarative
//! model over the current input dataset is re-solved in the background when
//! inputs change; solution, status and scenario rows are emitted
//! incrementally. Factory: [`OptimizationTransformerFactory`]
//! (`drasi.standard/optimization`). See the crate README for the model and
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
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition, ServiceBindings,
    UpdatePlanner,
};
use std::sync::Arc;

use crate::config::OptimizationConfig;

/// Plugin library identity.
/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The transformer's factory kind.
pub const STANDARD_OPTIMIZATION: &str = "drasi.standard/optimization";

/// Constructs independent, initially empty optimization transformers.
pub struct OptimizationTransformerFactory;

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
        vec![Arc::new(OptimizationTransformerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

/// The current solution `out` gives a new reader.
fn starting_state() -> drasi_plugin_sdk::contracts::Claim {
    drasi_plugin_sdk::contracts::Claim::output(
        drasi_plugin_sdk::contracts::Capability::StartingState,
        PortId::output(),
    )
}

impl OptimizationTransformerFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        OptimizationConfig::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for OptimizationTransformerFactory {
    /// Declares a volatile transformer: outputs carry a new producer
    /// identity on every construction, and give a new reader the current
    /// solution.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        Ok(request.volatile_transformer().providing(starting_state()))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        OptimizationConfig::definition()
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_OPTIMIZATION, &OptimizationConfig::definition())
            .with_capabilities(Capabilities {
                wakeups: true,
                output_snapshots: vec![PortId::output()],
                output_progress: Some(OutputProgress::Origin),
                erases_owned_state: true,
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Recreate],
                ..Capabilities::default()
            })
            .with_kind_capabilities(
                drasi_plugin_sdk::wire::kind_lists::volatile_transformer()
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
            Component::Transformer(Box::new(component::OptimizationTransformer::new(
                self.metadata().descriptor(request.id.clone())?,
                config,
                request.scope.as_ref(),
            )?))
            .into(),
        )
    }
}

impl UpdatePlanner for OptimizationTransformerFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}
