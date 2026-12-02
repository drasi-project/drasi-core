// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for tests that drive components directly: the
//! Host SDK unit tests' contexts, plus contexts for SDK components.
#![allow(dead_code)]

#[path = "../../src/computation/test_hooks.rs"]
mod host;
pub use host::*;

/// Contexts for driving SDK components directly.
pub mod sdk {
    use drasi_plugin_sdk::lifecycle::{StartContext, StopContext, StopMode};

    pub fn start_ctx() -> StartContext {
        StartContext::new(super::scope("test-start"), None)
    }

    pub fn stop_ctx() -> StopContext {
        StopContext::new(super::scope("test-stop"), StopMode::Drain)
    }
}
