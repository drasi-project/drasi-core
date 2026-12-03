// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi.network/sse-reaction`: a ComputationGraph reaction that serves
//! volatile graph-change notifications to browsers over Server-Sent Events,
//! with optional output-snapshot reads. See DESIGN.md and CONFIGURATION.md.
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
mod component;
mod config;
mod render;
mod routing;

use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;
use std::sync::Arc;

pub use component::{sse_payload, SseReactionFactory};
pub use config::SseReactionConfig;
pub use routing::{SseExtension, SseRoute};

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const NETWORK_SSE_REACTION: &str = "drasi.network/sse-reaction";

pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(SseReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
