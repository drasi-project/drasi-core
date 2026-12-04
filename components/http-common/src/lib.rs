// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! HTTP helpers shared by the HTTP plugins: payload parsing and the source
//! mapping templates (feature `mapping`), and the outbound HTTP clients
//! (feature `client`). This crate contains no listener or component factory.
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
#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "mapping")]
pub mod content;
#[cfg(feature = "client")]
pub mod http_client;
#[cfg(feature = "mapping")]
pub mod template;
