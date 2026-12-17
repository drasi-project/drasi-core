// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The inter-instance bridge: DrasiLib's built-in bridge source
//! (`drasi.source/bridge`, [`BridgeSourceFactory`]) and bridge reaction
//! (`drasi.reaction/bridge`, [`BridgeReactionFactory`]), with their protocol,
//! transports, controls and recovery state.
//!
//! The bridge is internal infrastructure, not a plugin: it carries the data
//! that crosses an isolation boundary between a DrasiLib instance and the
//! child instance that runs an isolation group in its own process, and links
//! separately hosted instances. A host links it statically and registers
//! [`built_in`] next to the plugins it loads; it is never built or loaded as a
//! plugin library. See `DESIGN.md` for its reliability contract and
//! `CONFIGURATION.md` for its settings.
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
mod boundary;
#[doc(hidden)]
pub mod client;
#[doc(hidden)]
pub mod codec;
#[doc(hidden)]
pub mod config;
#[doc(hidden)]
pub mod definition;
mod endpoint_control;
mod error;
mod payload;
#[doc(hidden)]
pub mod protocol;
mod reaction;
#[doc(hidden)]
pub mod receiver;
mod source;
mod starting_state;
#[doc(hidden)]
pub mod state;
mod tls_recipe;
pub mod transport;

use std::sync::Arc;

use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;

pub use boundary::{IngressCut, IngressDrainStatus};
pub use client::BridgeControl;
pub use codec::PortableEnvelopeCodec;
pub use config::{BridgeConfig, Limits, Namespace, PortableDelivery, Profile, Transport};
pub use endpoint_control::BridgeEndpointControl;
pub use error::{BridgeError, ErrorCode, Result};
pub use protocol::{AcceptanceBoundary, LinkStatus, Receipt, StateFrame, PROTOCOL_VERSION};
pub use reaction::{BridgeReaction, BridgeReactionFactory};
pub use source::{BridgeSource, BridgeSourceFactory};
pub use starting_state::{encode_contents, StartingState};
pub use tls_recipe::{TlsRecipeKind, TlsResourceRecipe, TlsRole};
pub use transport::TlsResource;

/// The kind of the bridge source, which DrasiLib generates beside a
/// subscriber whose producer runs in another instance.
pub const BRIDGE_SOURCE_KIND: &str = "drasi.source/bridge";
/// The kind of the bridge reaction, which DrasiLib generates beside the
/// producer of a subscriber in another instance.
pub const BRIDGE_REACTION_KIND: &str = "drasi.reaction/bridge";

/// The identity under which a host registers the bridge factories.
pub const BRIDGE_ID: &str = env!("CARGO_PKG_NAME");

/// The bridge source and reaction factories, for a host to link statically
/// (`PluginLibrary::from_definition`) wherever a definition's bridge kinds
/// must resolve: a host that runs isolation groups, its child instances, and
/// a host whose definitions link separately hosted instances.
///
/// # Errors
///
/// Returns an error if the SDK refuses the factories' metadata.
pub fn built_in() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        BRIDGE_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(BridgeSourceFactory),
            Arc::new(BridgeReactionFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_built_in_definition_is_valid_and_has_both_kinds() {
        let definition = super::built_in().expect("valid bridge definition");
        let kinds: Vec<_> = definition
            .metadata()
            .factories
            .iter()
            .map(|factory| factory.implementation.name.to_string())
            .collect();
        assert_eq!(
            kinds,
            [super::BRIDGE_SOURCE_KIND, super::BRIDGE_REACTION_KIND]
        );
    }
}
