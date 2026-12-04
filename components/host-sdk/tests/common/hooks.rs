// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for tests that drive components directly: the
//! shared DrasiLib contexts, plus contexts for SDK components.
#![allow(dead_code, unused_imports)]

pub use drasi_lib::test_support::lifecycle_contexts::{
    apply as apply_ctx, dispose as dispose_ctx, erase as erase_ctx, initialize as initialize_ctx,
    pause as pause_ctx, resume as resume_ctx, scope, start as start_ctx, stop as stop_ctx,
};

/// Contexts for driving SDK components directly.
pub mod sdk {
    use drasi_plugin_sdk::lifecycle::{StartContext, StopContext, StopMode};
    use drasi_plugin_sdk::testing::contexts::scope_with_deadline;

    pub fn start_ctx() -> StartContext {
        StartContext::new(scope_with_deadline("test-start", None), None)
    }

    pub fn stop_ctx() -> StopContext {
        StopContext::new(scope_with_deadline("test-stop", None), StopMode::Drain)
    }
}
