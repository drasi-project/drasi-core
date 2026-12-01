// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle hook contexts for unit tests that drive components directly.

use crate::computation::v1::{
    CancellationToken, DisposeContext, DisposeReason, OperationScope, StartContext, StateIntent,
    StopContext, StopMode,
};

fn scope() -> OperationScope {
    OperationScope::new("test", "component", 1, None, CancellationToken::new())
}

pub(crate) fn start() -> StartContext {
    StartContext::new(scope())
}

pub(crate) fn stop() -> StopContext {
    StopContext::new(scope(), StopMode::Drain)
}

pub(crate) fn erase() -> DisposeContext {
    DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
        .expect("removal may erase state")
}
