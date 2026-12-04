// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for tests that drive components directly, outside a
//! graph. Every context has a fresh operation scope without a deadline whose
//! cancellation is never requested.

use crate::graph::{
    ApplyContext, CancellationToken, DisposeContext, DisposeReason, InitializeContext,
    OperationScope, PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    UpdateBoundary,
};
use std::sync::atomic::{AtomicU64, Ordering};

/// A fresh operation scope named after `operation`, as the graph would issue.
pub fn scope(operation: &str) -> OperationScope {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    OperationScope::new(
        format!("{operation}-{id}"),
        "component",
        1,
        None,
        CancellationToken::new(),
    )
}

/// An Initialize context.
pub fn initialize() -> InitializeContext {
    InitializeContext::new(scope("initialize"))
}

/// A Start context.
pub fn start() -> StartContext {
    StartContext::new(scope("start"))
}

/// A Pause context.
pub fn pause() -> PauseContext {
    PauseContext::new(scope("pause"))
}

/// A Resume context.
pub fn resume() -> ResumeContext {
    ResumeContext::new(scope("resume"))
}

/// A draining Stop context.
pub fn stop() -> StopContext {
    StopContext::new(scope("stop"), StopMode::Drain)
}

// INVARIANT: shutdown preserves state
#[allow(clippy::expect_used)]
/// A shutdown Dispose context that preserves state.
pub fn dispose() -> DisposeContext {
    DisposeContext::new(
        scope("dispose"),
        DisposeReason::Shutdown,
        StateIntent::Preserve,
        1,
    )
    .expect("shutdown preserves state")
}

// INVARIANT: removal may erase state
#[allow(clippy::expect_used)]
/// A removal Dispose context that erases state.
pub fn erase() -> DisposeContext {
    DisposeContext::new(
        scope("erase"),
        DisposeReason::Removal,
        StateIntent::Erase,
        1,
    )
    .expect("removal may erase state")
}

/// An Apply context at `boundary`.
pub fn apply(boundary: UpdateBoundary) -> ApplyContext {
    ApplyContext::new(scope("apply"), boundary)
}
