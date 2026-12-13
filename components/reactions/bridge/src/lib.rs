// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bridge reaction plugin (`drasi.bridge/reaction`, factory
//! [`BridgeReactionFactory`]): the sending endpoint of an inter-instance
//! bridge link. Each input is one admission at the receiver. A durable sender
//! keeps its sender mapping in a synced file it owns under
//! `mappingDirectory`, so a replayed input resolves to the same receiver
//! sequence and is never admitted twice. A volatile sender carries the
//! producer's current contents too: its input is a snapshot input, and it
//! sends them at the start of each receiver session, before any change. See
//! `README.md` in this crate;
//! configuration, transports and TLS are described in `drasi-bridge-common`.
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

use drasi_bridge_common::{config, definition};
use drasi_plugin_sdk::contracts::{ComponentRole, GraphChangeCodec};
use drasi_plugin_sdk::{
    contracts::ComponentDescription, wire::CreateRequest, wire::DescribeRequest, Capabilities,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, PluginDefinition,
    ServiceBindings,
};
use std::sync::Arc;

pub use component::BridgeReaction;
pub use drasi_bridge_common::{
    AcceptanceBoundary, BridgeConfig, BridgeControl, BridgeEndpointControl, BridgeError, ErrorCode,
    IngressCut, Limits, LinkStatus, Namespace, PortableDelivery, PortableEnvelopeCodec, Profile,
    Receipt, TlsRecipeKind, TlsResourceRecipe, TlsRole, Transport, BRIDGE_REACTION,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");

/// Creates [`BRIDGE_REACTION`] reactions.
pub struct BridgeReactionFactory;

/// Returns the plugin definition, linked statically or exported by the
/// library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(BridgeReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl Factory for BridgeReactionFactory {
    /// Describes the input: a durable sender keys its mapping on the producer's restart-stable
    /// identity and requires exactly-once input; a volatile sender is
    /// unkeyed.
    fn describe(&self, request: &DescribeRequest) -> anyhow::Result<ComponentDescription> {
        let config = definition::parse(&request.request, ComponentRole::Reaction, false)?;
        Ok(config::sender_description(&request.descriptor, &config))
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition::definition(ComponentRole::Reaction)
    }

    fn metadata(&self) -> FactoryMetadata {
        definition::metadata(
            ComponentRole::Reaction,
            Capabilities {
                // A durable sender removes its own mapping file.
                erases_owned_state: true,
                // Its stream is its one input connection's.
                binds_inputs: true,
                // It carries the producer's current contents to the source.
                snapshot_inputs: vec![drasi_plugin_sdk::contracts::PortId::input()],
                ..Capabilities::default()
            },
        )
    }

    fn validate(&self, request: &drasi_plugin_sdk::wire::ValidateRequest) -> anyhow::Result<()> {
        definition::parse(&request.request, ComponentRole::Reaction, false).map(drop)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        _services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let config = definition::parse(request, ComponentRole::Reaction, false)?;
        let scope = request
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the bridge reaction requires its graph scope"))?;
        Ok(Component::Reaction(Box::new(BridgeReaction::new(
            config,
            scope.graph_id.clone(),
        )?))
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_definition_is_valid() {
        plugin().expect("valid bridge reaction plugin");
    }
}
