// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for tests that drive components directly: the
//! shared DrasiLib contexts, plus contexts for SDK components.
#![allow(dead_code)]

pub use drasi_lib::test_support::lifecycle_contexts::*;

/// Contexts for driving SDK components directly, without a deadline.
pub mod sdk {
    use drasi_plugin_sdk::lifecycle::{StartContext, StopContext, StopMode};
    use drasi_plugin_sdk::testing::contexts::scope_with_deadline;

    pub fn start() -> StartContext {
        StartContext::new(scope_with_deadline("test-start", None), None)
    }

    pub fn stop() -> StopContext {
        StopContext::new(scope_with_deadline("test-stop", None), StopMode::Drain)
    }
}
