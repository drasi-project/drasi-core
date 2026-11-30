// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for tests that drive components directly.

use drasi_lib::computation::v1::{
    CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
    PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
};

fn scope() -> OperationScope {
    OperationScope::new("test", "component", 1, None, CancellationToken::new())
}

pub fn initialize() -> InitializeContext {
    InitializeContext::new(scope())
}

pub fn start() -> StartContext {
    StartContext::new(scope())
}

pub fn pause() -> PauseContext {
    PauseContext::new(scope())
}

pub fn resume() -> ResumeContext {
    ResumeContext::new(scope())
}

pub fn stop() -> StopContext {
    StopContext::new(scope(), StopMode::Drain)
}

pub fn dispose() -> DisposeContext {
    DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
        .expect("shutdown preserves state")
}

pub fn erase() -> DisposeContext {
    DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
        .expect("removal may erase state")
}
