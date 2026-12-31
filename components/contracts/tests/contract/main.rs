// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The component contract (`drasi_contracts::contract`): every example of
//! section 1 of `lib/spec/overhaul/call-sites.md`, as the page has it, run
//! against the stand-in for the graph's side (`contract::testing`).

mod bootstrap_provider;
mod changes_of_settings;
mod delayed_work;
mod exports;
mod hooks;
mod index;
mod kit;
mod look_before_push;
mod model;
mod model_with_state;
mod needs;
mod outside_state;
mod outside_values;
mod reaction;
mod schema;
mod settings;
mod small_calls;
mod source;
mod stored_values;
mod values;
mod webhook;

/// The examples name the plugin SDK, which will give the contract to authors.
extern crate self as drasi_plugin_sdk;
pub use drasi_contracts::contract::export_plugin;
pub mod prelude {
    pub use drasi_contracts::contract::prelude::*;
}
