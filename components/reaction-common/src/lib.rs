// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Route template configuration shared by the templating reaction plugins.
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
pub mod templates;

pub use templates::{OperationType, RouteTemplates, TemplateSpec};
