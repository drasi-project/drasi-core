// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared helpers for the network components: ingress configuration,
//! listener security (authentication, rate limiting, TLS) and the shared
//! HTTP listener, the source ingress runtime with pause/stop control, durable
//! admission, adaptive batching, per-input reaction outcomes, client TLS,
//! delivery identities and wire conversion (with the HTTP source's wire
//! models).
//!
//! This crate registers no component factories. Each component crate owns its
//! configuration type, factory, transport and export.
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
#[cfg(any(
    feature = "http-reaction",
    feature = "grpc-reaction",
    feature = "ingress"
))]
pub mod batching;
#[cfg(feature = "client-tls")]
pub mod client_tls;
pub mod config;
#[cfg(feature = "ingress")]
pub mod durable;
#[cfg(feature = "listener")]
pub mod gate;
#[cfg(feature = "grpc-listener")]
pub mod grpc_incoming;
#[cfg(feature = "ingress")]
pub mod ingress;
#[cfg(feature = "reaction")]
pub mod outcome;
#[cfg(feature = "listener")]
pub mod security;
#[cfg(feature = "listener")]
pub mod server;
#[cfg(feature = "ingress")]
pub mod update;
pub mod wire;

/// The TLS acceptor used by the shared listener, for transports that run
/// their own accept loop with the same rustls configuration.
#[cfg(feature = "listener")]
pub use tokio_rustls;

pub mod proto {
    #[cfg(feature = "grpc-reaction")]
    pub use drasi_grpc_common::reaction;
    #[cfg(feature = "grpc-source")]
    pub use drasi_grpc_common::source;
}
