// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Log reaction plugin (`drasi.standard/log`).
//!
//! Renders each standard graph change with a per-output Handlebars template
//! (or as JSON or a compact one-line form) and emits it to the host's logger
//! (through the SDK's logging bridge when loaded as a library), stdout or
//! stderr. Each input completes (`Handled`) only after all of its lines were
//! emitted and, for stdout/stderr, flushed by a writer thread, so a blocked
//! stream never blocks the async runtime. Templates are compiled and validated
//! at construction; render failures follow an explicit `fallback` or `strict`
//! policy; most settings update in place.
//!
//! Factory: [`LogReactionFactory`]. See `DESIGN.md` and `CONFIGURATION.md`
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
pub mod config;
mod output;
mod render;

use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, ReactionCompletion, ReactionOutputs,
};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
};
use std::sync::Arc;

pub use config::LogReactionConfig;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.standard/log`.
pub const STANDARD_LOG: &str = "drasi.standard/log";

/// Creates [`STANDARD_LOG`] reactions.
pub struct LogReactionFactory;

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
        vec![Arc::new(LogReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for LogReactionFactory {
    /// Declares unkeyed inputs (delivery is not keyed on producer identity)
    /// and nothing else, after the rules `create` applies: every template
    /// compiles, and every alias and route names an incoming output.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        use drasi_plugin_sdk::contracts::RefusesSetting;
        let config = LogReactionConfig::parse(request.request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.request.inputs, &config.outputs)
            .at_setting("outputs")?;
        render::Renderer::compile(&config)?;
        render::validate_routes(&config, &outputs).at_setting("routes")?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        LogReactionConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            STANDARD_LOG,
            &LogReactionConfig::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            binds_inputs: true,
            management: true,
            update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Recreate],
            erases_owned_state: true,
            ..Capabilities::default()
        })
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = LogReactionConfig::parse(request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.inputs, &config.outputs)?;
        Ok(Component::Reaction(Box::new(component::LogReaction::new(
            self.metadata().descriptor(request.id.clone())?,
            config,
            outputs,
        )?))
        .into())
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for LogReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

#[cfg(test)]
mod tests;
