// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stockroom's own plugin: a source, a reaction and a continuous model,
//! written against the plugin SDK alone.

mod feed;
mod notifier;
mod priority;

use feed::WarehouseFeedFactory;
use notifier::ReorderNotifierFactory;
use priority::ReorderPriorityFactory;

// ANCHOR: plugin-definition
/// The plugin's definition: its identity, its factories and the record
/// schemas they use.
pub(crate) fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    drasi_plugin_sdk::PluginDefinition::new(
        "stockroom-plugins",
        env!("CARGO_PKG_VERSION"),
        vec![
            std::sync::Arc::new(WarehouseFeedFactory),
            std::sync::Arc::new(ReorderNotifierFactory),
            std::sync::Arc::new(ReorderPriorityFactory),
        ],
        vec![drasi_plugin_sdk::contracts::GraphChangeCodec::schema()],
    )
}
// ANCHOR_END: plugin-definition
