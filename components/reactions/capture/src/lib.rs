// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! File capture reaction (`drasi.standard/capture`, factory
//! [`CaptureReactionFactory`]).
//!
//! Writes each input envelope as one JSON frame per line to the file at
//! `path`, truncating it at Start unless `append` is set. An input completes
//! (`Handled`) once its frame is written and flushed, not synced to disk; a
//! failed write is cut back to the last complete frame, so a retry never
//! follows a partial one. See `README.md` in this crate.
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

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction's factory kind.
pub const STANDARD_CAPTURE: &str = "drasi.standard/capture";

/// Creates [`STANDARD_CAPTURE`] reactions.
pub struct CaptureReactionFactory;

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
        vec![Arc::new(CaptureReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl CaptureReactionFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        config::Configuration::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for CaptureReactionFactory {
    /// Describes unkeyed inputs: delivery is not keyed on producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let configuration = config::Configuration::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(configuration.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            STANDARD_CAPTURE,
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
            Component::Reaction(Box::new(component::CaptureReaction::new(
                self.metadata().descriptor(request.id.clone())?,
                request.configuration.clone(),
            )?))
            .into(),
        )
    }
}
