// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for tests that drive components directly, outside a
//! graph. Every context has an operation scope without a deadline whose
//! cancellation is never requested.

use crate::graph::{
    CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
    PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
};

fn scope() -> OperationScope {
    OperationScope::new("test", "component", 1, None, CancellationToken::new())
}

/// An Initialize context.
pub fn initialize() -> InitializeContext {
    InitializeContext::new(scope())
}

/// A Start context.
pub fn start() -> StartContext {
    StartContext::new(scope())
}

/// A Pause context.
pub fn pause() -> PauseContext {
    PauseContext::new(scope())
}

/// A Resume context.
pub fn resume() -> ResumeContext {
    ResumeContext::new(scope())
}

/// A draining Stop context.
pub fn stop() -> StopContext {
    StopContext::new(scope(), StopMode::Drain)
}

// INVARIANT: shutdown preserves state
#[allow(clippy::expect_used)]
/// A shutdown Dispose context that preserves state.
pub fn dispose() -> DisposeContext {
    DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
        .expect("shutdown preserves state")
}

// INVARIANT: removal may erase state
#[allow(clippy::expect_used)]
/// A removal Dispose context that erases state.
pub fn erase() -> DisposeContext {
    DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
        .expect("removal may erase state")
}
