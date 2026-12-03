// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    ComponentObservations, ExecutionContext, ExecutionScope, ObservedOperation,
    OperationObservation, TelemetryError,
};
use drasi_contracts::sync::MutexExt;
use std::{
    cell::RefCell,
    future::Future,
    sync::{Arc, Mutex},
};
use tracing::Instrument;

struct State {
    observation: Option<OperationObservation>,
    closed: bool,
}

/// A query-local, lazily started bootstrap run. Never part of persisted state.
#[derive(Clone)]
pub struct BootstrapTrace {
    owner: Arc<ComponentObservations>,
    scope: ExecutionScope,
    start: ExecutionContext,
    state: Arc<Mutex<State>>,
}

thread_local! {
    static CURRENT: RefCell<Option<BootstrapTrace>> = const { RefCell::new(None) };
}

struct CurrentGuard(Option<BootstrapTrace>);

impl Drop for CurrentGuard {
    fn drop(&mut self) {
        CURRENT.with(|current| current.replace(self.0.take()));
    }
}

impl BootstrapTrace {
    #[cfg(test)]
    pub(crate) fn capture() -> Self {
        Self {
            owner: ComponentObservations::current_or_disabled(),
            scope: ExecutionScope::capture(),
            start: ExecutionContext::current(),
            state: Arc::new(Mutex::new(State {
                observation: None,
                closed: false,
            })),
        }
    }

    pub fn current() -> Option<Self> {
        CURRENT.with(|current| current.borrow().clone())
    }

    // INVARIANT: started bootstrap
    #[allow(clippy::expect_used)]
    /// Call immediately before confirmed snapshot initialization, not replay.
    pub fn start(&self) -> Result<ExecutionContext, TelemetryError> {
        let mut state = self.state.lock_checked("telemetry bootstrap")?;
        if state.closed {
            return Err(TelemetryError::Invalid(
                "bootstrap trace is already closed".into(),
            ));
        }
        if state.observation.is_none() {
            state.observation = Some(self.scope.in_scope(|| {
                self.owner.root(
                    ObservedOperation::Bootstrap,
                    &self.start,
                    Default::default(),
                )
            })?);
        }
        Ok(state
            .observation
            .as_ref()
            .expect("started bootstrap")
            .context()
            .clone())
    }

    /// Propagates lazy initialization ownership while preserving poll/drop scope.
    pub async fn scope<T>(&self, future: impl Future<Output = T>) -> Result<T, TelemetryError> {
        let (context, span) = {
            let state = self.state.lock_checked("telemetry bootstrap")?;
            match &state.observation {
                Some(observation) => (observation.context().clone(), observation.span()),
                None => (self.start.clone(), tracing::Span::none()),
            }
        };
        let future = ExecutionScope::capture()
            .with_context(context)
            .scope(future.instrument(span));
        let mut future = std::pin::pin!(future);
        Ok(self
            .owner
            .scope(std::future::poll_fn(|cx| {
                let _current =
                    CurrentGuard(CURRENT.with(|current| current.replace(Some(self.clone()))));
                future.as_mut().poll(cx)
            }))
            .await)
    }

    #[cfg(test)]
    pub(crate) fn guard(&self) -> BootstrapTraceGuard {
        BootstrapTraceGuard(self.clone())
    }

    #[cfg(test)]
    fn finish(&self, outcome: usize) {
        let mut state = self.state.lock().unwrap_or_else(|error| {
            log::error!("Closing poisoned bootstrap telemetry: {error}");
            error.into_inner()
        });
        if !state.closed {
            if let Some(mut observation) = state.observation.take() {
                observation.finish(outcome);
            }
            state.closed = true;
        }
    }
}

/// One bounded provider snapshot read by a host that drives a component's
/// bootstrap: a `bootstrap.snapshot` span with its input and change counts,
/// not a span per record. Dropping it unfinished records a cancellation.
pub struct SnapshotRead {
    observation: OperationObservation,
    inputs: usize,
    changes: usize,
}

impl SnapshotRead {
    /// Begin in the current component's scope, under the current context.
    pub fn begin() -> Result<Self, TelemetryError> {
        Ok(Self {
            observation: ComponentObservations::current_or_disabled().begin(
                ObservedOperation::Snapshot,
                &ExecutionContext::current(),
                Default::default(),
            )?,
            inputs: 0,
            changes: 0,
        })
    }

    /// Count one snapshot record carrying `changes` changes.
    pub fn input(&mut self, changes: usize) {
        self.inputs = self.inputs.saturating_add(1);
        self.changes = self.changes.saturating_add(changes);
    }

    pub fn finish(mut self, success: bool) {
        self.observation.finish(usize::from(!success));
    }
}

impl Drop for SnapshotRead {
    fn drop(&mut self) {
        let count = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
        self.observation.record("input_count", count(self.inputs));
        self.observation.record("change_count", count(self.changes));
    }
}

#[cfg(test)]
pub(crate) struct BootstrapTraceGuard(BootstrapTrace);

#[cfg(test)]
impl BootstrapTraceGuard {
    #[cfg(test)]
    pub(crate) fn finish(&self, success: bool) {
        self.0.finish(if success { 0 } else { 1 });
    }
}

#[cfg(test)]
impl Drop for BootstrapTraceGuard {
    fn drop(&mut self) {
        self.0.finish(2);
    }
}
