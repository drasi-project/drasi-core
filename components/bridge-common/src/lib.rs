// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared bridge protocol, transport, controls and recovery state. The
//! source and reaction plugins live in their own crates.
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
#[doc(hidden)]
pub mod receiver;
mod starting_state;
#[doc(hidden)]
pub mod state;
mod tls_recipe;
pub mod transport;

pub use boundary::{IngressCut, IngressDrainStatus};
pub use client::BridgeControl;
pub use codec::PortableEnvelopeCodec;
pub use config::{BridgeConfig, Limits, Namespace, PortableDelivery, Profile, Transport};
pub use endpoint_control::BridgeEndpointControl;
pub use error::{BridgeError, ErrorCode, Result};
pub use protocol::{AcceptanceBoundary, LinkStatus, Receipt, StateFrame, PROTOCOL_VERSION};
pub use starting_state::{encode_contents, StartingState};
pub use tls_recipe::{TlsRecipeKind, TlsResourceRecipe, TlsRole};
pub use transport::TlsResource;

pub const BRIDGE_SOURCE: &str = "drasi.bridge/source";
pub const BRIDGE_REACTION: &str = "drasi.bridge/reaction";
