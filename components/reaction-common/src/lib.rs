// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reaction configuration and rendering shared by the reaction plugins.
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
        clippy::undocumented_unsafe_blocks
    )
)]
pub mod templates;

#[cfg(feature = "sse")]
pub mod sse;

pub use templates::{input_alias, input_aliases, OperationType, RouteTemplates, TemplateSpec};
