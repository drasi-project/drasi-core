// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Profiler reaction (`drasi.standard/profiler`, factory
//! [`ProfilerReactionFactory`]).
//!
//! Reads the profiling metadata of query output envelopes, keeps a bounded
//! window of samples (`windowSize`) and reports latency statistics every
//! `reportIntervalMs` milliseconds as `info` records with the `log` target
//! [`REPORT_TARGET`]. Inputs complete with `Handled`; an input without query
//! output metadata fails permanently and follows `onPermanentFailure`. See
//! `README.md` in this crate.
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

use drasi_plugin_sdk::contracts::{GraphChangeCodec, ReactionCompletion};
use drasi_plugin_sdk::{
    wire::CreateRequest, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginDefinition,
};
use std::sync::Arc;

pub use component::REPORT_TARGET;
pub use config::ProfilerReactionConfig;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction's factory kind.
pub const STANDARD_PROFILER: &str = "drasi.standard/profiler";

/// Creates [`STANDARD_PROFILER`] reactions.
pub struct ProfilerReactionFactory;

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
        vec![Arc::new(ProfilerReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl ProfilerReactionFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        ProfilerReactionConfig::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for ProfilerReactionFactory {
    /// Describes unkeyed inputs: delivery is not keyed on producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let config = ProfilerReactionConfig::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            STANDARD_PROFILER,
            &config::definition(),
            ReactionCompletion::Handled,
        )
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::Reaction(Box::new(component::ProfilerReaction::new(
                self.metadata().descriptor(request.id.clone())?,
                ProfilerReactionConfig::parse(request.configuration.clone())?,
            )))
            .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::__host::ExportedPlugin;
    use drasi_plugin_sdk::contracts::ComponentRole;

    #[test]
    fn factory_exports_a_handled_reaction() -> anyhow::Result<()> {
        ExportedPlugin::new(plugin()?)?;
        let metadata = ProfilerReactionFactory.metadata();
        assert_eq!(metadata.role, ComponentRole::Reaction);
        assert_eq!(metadata.completion, Some(ReactionCompletion::Handled));
        Ok(())
    }
}
