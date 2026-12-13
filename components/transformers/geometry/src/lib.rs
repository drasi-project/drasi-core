// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A planar geometry transformer: reads geometries from graph-change
//! records, groups them into configured sets and incrementally emits a record
//! for every pair of members satisfying a configured spatial relation. It is
//! one implementation of the shared stateful-transformer runtime: its inputs,
//! memberships and records are durable, and it bootstraps, follows, replays
//! and rebuilds like any other stateful transformer. See the crate README for
//! configuration and semantics. Factory: [`GeometryTransformerFactory`]
//! (`drasi.standard/geometry`).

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
mod shape;
mod state;

#[cfg(test)]
mod tests;

use anyhow::Context;
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    lifecycle::Assessment,
    transformer::{self, StatefulTransformer},
    wire::CreateRequest,
    wire::UpdateRequest,
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginDefinition, ServiceBindings, UpdatePlanner,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The transformer's factory kind.
pub const STANDARD_GEOMETRY: &str = "drasi.standard/geometry";

/// Constructs geometry transformers.
pub struct GeometryTransformerFactory;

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
        vec![Arc::new(GeometryTransformerFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
#[allow(missing_docs, reason = "The shared SDK macro emits ABI entry points.")]
mod plugin_exports {
    drasi_plugin_sdk::export_plugin!(super::plugin());
}

impl GeometryTransformerFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        component::GeometryLogic::check(&request.request).map(drop)
    }
}

impl Factory for GeometryTransformerFactory {
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        transformer::declare(request)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }

    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::transformer(STANDARD_GEOMETRY, &config::definition())
            .with_capabilities(Capabilities {
                update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Recreate],
                ..transformer::capabilities(true)
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
            .with_kind_capabilities(transformer::kind_capabilities())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        transformer::validate_reconstruction(request)?;
        let (logic, settings) = component::GeometryLogic::create(request)?;
        Ok(Component::Transformer(Box::new(StatefulTransformer::new(
            request,
            self.metadata().descriptor(request.id.clone())?,
            services
                .processing
                .context("the geometry transformer requires host-owned processing")?,
            logic,
            settings,
        )?))
        .into())
    }
}

/// Configuration-only planning; a running transformer also checks that an
/// in-place change fits what it retains.
impl UpdatePlanner for GeometryTransformerFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        Ok(component::plan(None, request)?.into())
    }
}
