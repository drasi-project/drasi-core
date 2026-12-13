// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! gRPC reaction plugins.
//!
//! * `drasi.network/grpc-reaction` calls
//!   `drasi.v1.ChangeService/ProcessChanges` with ordered, typed graph
//!   changes. A request completes (`Handled`) only when the receiver answers
//!   `success=true` with an exact `items_processed` count. Every request
//!   carries a stable `x-drasi-delivery-id` for receiver-side deduplication
//!   of retries and replays.
//! * `drasi.network/grpc-delivery` is the same reaction with the host's
//!   delivery tracking: the host `DeliveryRunner` hands it one operation at a
//!   time and records each completed one, so a replay after a restart repeats
//!   nothing that completed. Each request carries one change and the
//!   operation's delivery ID.
//!
//! Plaintext, TLS and mutual TLS endpoints are supported; the connection is
//! lazy unless `requireConnectedAtStart` is set.
//!
//! Factories: [`GrpcReactionFactory`] and [`GrpcDeliveryReactionFactory`].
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
mod changes;
mod component;
pub mod config;
mod delivery;
mod render;
mod transport;

use drasi_plugin_sdk::contracts::{
    ComponentUpdateMode, GraphChangeCodec, ReactionCompletion, ReactionOutputs,
};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, DeliveryReactionMode, Factory, FactoryMetadata,
    PluginDefinition,
};
use std::sync::Arc;

pub use config::{
    Compression, GrpcDeliveryConfig, GrpcReactionConfig, OutputFormat, PermanentFailurePolicy,
};
pub use drasi_network_common::proto;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind `drasi.network/grpc-reaction`.
pub const NETWORK_GRPC_REACTION: &str = "drasi.network/grpc-reaction";

/// Factory kind `drasi.network/grpc-delivery`.
pub const NETWORK_GRPC_DELIVERY: &str = "drasi.network/grpc-delivery";

/// Creates [`NETWORK_GRPC_REACTION`] reactions.
pub struct GrpcReactionFactory;

/// Creates [`NETWORK_GRPC_DELIVERY`] delivery reactions.
pub struct GrpcDeliveryReactionFactory;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library. The gRPC reaction is the first factory.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(GrpcReactionFactory),
            Arc::new(GrpcDeliveryReactionFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

fn managed() -> Capabilities {
    Capabilities {
        binds_inputs: true,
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

/// The rules `create` applies to the bound inputs, as refusals: every
/// alias names an incoming output, and every template route one of them.
fn check_outputs(
    config: &GrpcReactionConfig,
    inputs: &[drasi_plugin_sdk::contracts::InputBinding],
) -> anyhow::Result<()> {
    use drasi_plugin_sdk::contracts::RefusesSetting;
    let outputs = ReactionOutputs::from_inputs(inputs, &config.outputs).at_setting("outputs")?;
    config
        .validate_outputs(&outputs)
        .at_setting("outputTemplates")
}

impl Factory for GrpcReactionFactory {
    /// Declares unkeyed inputs: delivery is not keyed on producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = GrpcReactionConfig::parse(request.request.configuration.clone())?;
        check_outputs(&config, &request.request.inputs)?;
        Ok(request.unkeyed_reaction(config.on_permanent_failure))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        GrpcReactionConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            NETWORK_GRPC_REACTION,
            &GrpcReactionConfig::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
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
        let config = GrpcReactionConfig::parse(request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.inputs, &config.outputs)?;
        Ok(Component::Reaction(Box::new(component::GrpcReaction::new(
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

impl drasi_plugin_sdk::UpdatePlanner for GrpcReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        component::assess(request)
    }
}

/// The lists of [`NETWORK_GRPC_DELIVERY`]: its input always requires
/// `exactlyOnceDelivery`, since it delivers through the host's delivery
/// runner keyed on durable producer identity.
pub fn delivery_kind_capabilities() -> drasi_plugin_sdk::contracts::KindCapabilities {
    use drasi_plugin_sdk::contracts::{Capability, Claim, KindCapabilities};
    KindCapabilities::new().with_requires(Claim::any_input(Capability::ExactlyOnceDelivery))
}

impl Factory for GrpcDeliveryReactionFactory {
    /// Declares exactly-once inputs keyed on durable producer identity.
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = GrpcDeliveryConfig::parse(request.request.configuration.clone())?;
        check_outputs(config.settings(), &request.request.inputs)?;
        Ok(request.delivery_reaction(
            drasi_plugin_sdk::contracts::DeliveryGuarantee::ExactlyOnce,
            config.settings().on_permanent_failure,
        ))
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        GrpcDeliveryConfig::definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::reaction(
            NETWORK_GRPC_DELIVERY,
            &GrpcDeliveryConfig::definition(),
            ReactionCompletion::Handled,
        )
        .with_capabilities(Capabilities {
            services: drasi_plugin_sdk::HostServices {
                delivery_reaction: Some(DeliveryReactionMode::External),
                ..Default::default()
            },
            ..managed()
        })
        .with_kind_capabilities(delivery_kind_capabilities())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: drasi_plugin_sdk::ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = GrpcDeliveryConfig::parse(request.configuration.clone())?;
        let outputs = ReactionOutputs::from_inputs(&request.inputs, &config.settings().outputs)?;
        Ok(
            Component::DeliveryReaction(Box::new(delivery::GrpcDeliveryReaction::new(
                self.metadata().descriptor(request.id.clone())?,
                config,
                outputs,
            )?))
            .into(),
        )
    }
    fn update_planner(&self) -> Option<&dyn drasi_plugin_sdk::UpdatePlanner> {
        Some(self)
    }
}

impl drasi_plugin_sdk::UpdatePlanner for GrpcDeliveryReactionFactory {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        delivery::assess(request)
    }
}

#[cfg(test)]
mod tests;
