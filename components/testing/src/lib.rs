// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Deterministic test components with no external dependencies, for tests
//! of component graphs and of changes to their configuration. They are real
//! plugins on the plugin SDK, loaded through the Host SDK like any other,
//! and no production registry includes them.
//!
//! | Kind | Role | What it does |
//! |---|---|---|
//! | [`TEST_SEQUENCE`] | source | Emits a scripted sequence of row inserts, updates and deletes, a step at a time when a test asks ([`sequence`]) |
//! | [`TEST_SEQUENCE_BOOTSTRAP`] | bootstrap provider | Serves the rows of its source's last step |
//! | [`TEST_KEYED_TOTAL`] | transformer | A durable per-group running total ([`keyed_total`]) |
//! | [`TEST_MAP_FILTER`] | transformer | A stateless filter and map ([`map_filter`]) |
//! | [`TEST_RECORDER`], [`TEST_DELIVERY_RECORDER`] | reaction | Records every change received ([`recorder`]) |
//! | [`TEST_RESULTS_VIEW`] | reaction | Holds the current results of its inputs, starting from their producers' current contents ([`results_view`]) |
//!
//! [`control`] is how a test drives the sources and reads the recorders and
//! results views;
//! [`script`] is the sources' script, from which a test computes what it
//! expects. See `README.md` in this crate.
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

pub mod control;
pub mod keyed_total;
pub mod map_filter;
pub mod recorder;
pub mod results_view;
pub mod script;
pub mod sequence;

use std::sync::Arc;

use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;

pub use keyed_total::{KeyedTotalTransformerFactory, TEST_KEYED_TOTAL};
pub use map_filter::{MapFilterTransformerFactory, TEST_MAP_FILTER};
pub use recorder::{
    DeliveryRecorderReactionFactory, RecorderReactionFactory, TEST_DELIVERY_RECORDER, TEST_RECORDER,
};
pub use results_view::{ResultsViewReactionFactory, TEST_RESULTS_VIEW};
pub use sequence::{
    SequenceBootstrapFactory, SequenceSourceFactory, TEST_SEQUENCE, TEST_SEQUENCE_BOOTSTRAP,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");

/// Returns the plugin definition, for static registration
/// (`PluginLibrary::from_definition`) or the dynamic export.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(SequenceSourceFactory),
            Arc::new(KeyedTotalTransformerFactory),
            Arc::new(MapFilterTransformerFactory),
            Arc::new(RecorderReactionFactory),
            Arc::new(DeliveryRecorderReactionFactory),
            Arc::new(ResultsViewReactionFactory),
        ],
        vec![Arc::new(SequenceBootstrapFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests {
    #[test]
    fn the_plugin_definition_is_accepted() -> anyhow::Result<()> {
        super::plugin()?;
        Ok(())
    }
}
