// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stockroom's plugin as a library that any host can load: the modules
//! Stockroom links from `src/extensions/`, exported through the plugin ABI.

// ANCHOR: plugin-library
#[path = "../../src/extensions/mod.rs"]
mod extensions;

/// The plugin's definition, the same one Stockroom links.
pub fn plugin() -> anyhow::Result<drasi_plugin_sdk::PluginDefinition> {
    extensions::plugin()
}

/// The settings structs of the plugin's kinds, for DrasiLib's builder.
pub use extensions::settings;

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
// ANCHOR_END: plugin-library
