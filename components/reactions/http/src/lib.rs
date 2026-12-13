// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! HTTP reaction plugins.
//!
//! * `drasi.network/http-reaction` sends each graph change (or, with adaptive
//!   batching, each run of changes) as an HTTP request rendered from
//!   optional Handlebars templates. Completion is `Handled`: the destination
//!   answered a configured success status. Every request carries a stable
//!   `x-drasi-delivery-id` for deduplication.
//! * `drasi.network/http-delivery` is an external delivery reaction: the
//!   host `DeliveryRunner` hands it each input batch, which it sends once to
//!   a confirming endpoint, completing only on an exact `200` echoing the
//!   batch identity.
//!
//! Factories: [`HttpReactionFactory`] and [`HttpDeliveryReactionFactory`].
//! See `DESIGN.md` and `CONFIGURATION.md` in this crate.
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
pub mod delivery;
pub mod delivery_reaction;
pub mod output;
mod render;
mod transport;

use drasi_network_common::wire;
use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, ReactionCompletion, ReactionOutputs,
};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, DeliveryReactionMode, Factory, FactoryMetadata,
    PluginDefinition,
};
use std::sync::Arc;

pub use config::{HttpReactionConfig, PermanentFailurePolicy};
pub use delivery_reaction::{HttpDeliveryConfig, HttpDeliveryReaction};
pub use transport::{StatusError, MAX_RESPONSE_BODY_BYTES};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.network/http-reaction`.
pub const NETWORK_HTTP_REACTION: &str = "drasi.network/http-reaction";
/// Factory kind `drasi.network/http-delivery`.
pub const NETWORK_HTTP_DELIVERY: &str = "drasi.network/http-delivery";

/// Creates [`NETWORK_HTTP_REACTION`] reactions.
pub struct HttpReactionFactory;

/// Creates [`NETWORK_HTTP_DELIVERY`] delivery reactions.
pub struct HttpDeliveryReactionFactory;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library. The HTTP reaction is the first factory.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(HttpReactionFactory),
            Arc::new(HttpDeliveryReactionFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

fn managed() -> Capabilities {
    Capabilities {
        management: true,
        update_modes: vec![
            ComponentUpdateMode::InPlace,
            ComponentUpdateMode::Restart,
            ComponentUpdateMode::Recreate,
        ],
        erases_owned_state: true,
        ..Capabilities::default()
    }
}

impl HttpReactionFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        use drasi_plugin_sdk::contracts::RefusesSetting;
        let config = HttpReactionConfig::parse(request.request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.request.inputs, &config.outputs)
            .at_setting("outputs")?;
        config
            .validate_outputs(&outputs)
            .at_setting("outputTemplates")
    }
}

impl Factory for HttpReactionFactory {
    /// Describes unkeyed inputs: delivery is not keyed on producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let config = HttpReactionConfig::parse(request.request.configuration.clone())?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        HttpReactionConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            NETWORK_HTTP_REACTION,
            &HttpReactionConfig::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            binds_inputs: true,
            services: drasi_plugin_sdk::HostServices {
                reaction_batching: true,
                ..Default::default()
            },
            ..managed()
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = HttpReactionConfig::parse(request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.inputs, &config.outputs)?;
        Ok(Component::Reaction(Box::new(component::HttpReaction::new(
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

impl drasi_plugin_sdk::UpdatePlanner for HttpReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

impl HttpDeliveryReactionFactory {
    /// The factory's own rules that its schema cannot express.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        HttpDeliveryConfig::parse(request.request.configuration.clone()).map(drop)
    }
}

impl Factory for HttpDeliveryReactionFactory {
    /// Describes exactly-once inputs keyed on durable producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        let config =
            delivery_reaction::HttpDeliveryConfig::parse(request.request.configuration.clone())?;
        Ok(request.delivery_reaction(
            drasi_plugin_sdk::contracts::DeliveryGuarantee::ExactlyOnce,
            config.on_permanent_failure,
        ))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        HttpDeliveryConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            NETWORK_HTTP_DELIVERY,
            &HttpDeliveryConfig::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            services: drasi_plugin_sdk::HostServices {
                delivery_reaction: Some(DeliveryReactionMode::External),
                ..Default::default()
            },
            ..managed()
        })
        .with_kind_capabilities(drasi_plugin_sdk::wire::kind_lists::delivery_reaction())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        Ok(
            Component::DeliveryReaction(Box::new(HttpDeliveryReaction::new(
                self.metadata().descriptor(request.id.clone())?,
                HttpDeliveryConfig::parse(request.configuration.clone())?,
            )?))
            .into(),
        )
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for HttpDeliveryReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        delivery_reaction::assess(request)
    }
}

#[cfg(test)]
mod tests;
