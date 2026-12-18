// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Browser dashboard reaction (`drasi.reaction/dashboard`).
//!
//! The Host supplies starting state through snapshot inputs. Bounded,
//! in-memory views provide an atomic snapshot and live tail to browsers;
//! no browser reads or compares producer cursors. See `DESIGN.md`.
#![warn(unreachable_pub)]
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
mod dashboards;
mod http;
mod rows;
mod session;
mod snapshots;

use std::sync::Arc;

use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, KindCapabilities, PortId, ReactionCompletion,
    ReactionOutputs, RefusesSetting,
};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    PluginDefinition, ServiceBindings,
};

pub use config::DashboardReactionConfig;
pub use dashboards::{Dashboard, GridOptions, Widget, WidgetGrid, WidgetType};

/// The plugin identity.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction kind.
pub const DASHBOARD_KIND: &str = "drasi.reaction/dashboard";

/// Creates dashboard reactions without performing I/O.
pub struct DashboardReactionFactory;

impl Factory for DashboardReactionFactory {
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        DashboardReactionConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            DASHBOARD_KIND,
            &self.configuration(),
            ReactionCompletion::Accepted,
        )
        .with_kind_capabilities(KindCapabilities::default())
        .with_capabilities(Capabilities {
            binds_inputs: true,
            snapshot_inputs: vec![PortId::input()],
            management: true,
            update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Restart],
            ..Capabilities::default()
        })
    }

    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = DashboardReactionConfig::parse(request.request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.request.inputs, &config.outputs)
            .at_setting("outputs")?;
        config.validate_outputs(&outputs).at_setting("dashboards")?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = DashboardReactionConfig::parse(request.configuration.clone())?;
        let outputs =
            ReactionOutputs::from_inputs(&request.inputs, &config.outputs).at_setting("outputs")?;
        config.validate_outputs(&outputs).at_setting("dashboards")?;
        Ok(
            Component::Reaction(Box::new(component::DashboardReaction::new(
                self.metadata().descriptor(request.id.clone())?,
                config,
                outputs,
            )?))
            .into(),
        )
    }
}

/// Returns the statically linked or dynamically exported plugin definition.
///
/// # Errors
///
/// Returns an error if the SDK refuses its metadata.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(DashboardReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
