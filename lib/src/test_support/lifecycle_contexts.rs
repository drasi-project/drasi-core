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

/// A Start context, carrying the incarnations the graph would assign the
/// output ports of DrasiLib's built-in kinds (`out`, and a time merge's
/// `late`).
// INVARIANT: the port names are valid.
#[allow(clippy::expect_used)]
pub fn start() -> StartContext {
    start_for(["out", "late"].map(|port| crate::graph::PortId::try_new(port).expect("port")))
}

/// A Start context carrying an incarnation for each of `ports`, newly
/// assigned as the graph assigns one to a component object's outputs.
pub fn start_for(ports: impl IntoIterator<Item = crate::graph::PortId>) -> StartContext {
    StartContext::new(scope("start")).with_output_incarnations(incarnations(ports))
}

/// An incarnation for each of `ports`, assigned by the graph's allocator as
/// it assigns one to a component object's outputs at its first start. A
/// test that drives an object directly keeps them for the object's later
/// starts, as the graph does.
pub fn incarnations(
    ports: impl IntoIterator<Item = crate::graph::PortId>,
) -> std::collections::BTreeMap<crate::graph::PortId, u64> {
    ports
        .into_iter()
        .map(|port| (port, crate::graph::incarnations::assign(0)))
        .collect()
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
