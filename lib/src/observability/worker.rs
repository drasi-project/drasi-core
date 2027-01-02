// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the code of a component reports of its own work: the spans and the numbers that it opens for
//! a unit of it, as a service that takes requests does. The graph opens those of its steps itself
//! (`flow`).

use super::{
    ComponentObservations, ExecutionContext, ExecutionScope, ObservedOperation, OperationFields,
    OperationObservation, TelemetryError,
};
use std::{future::Future, sync::Arc};
use tokio::time::Instant;

/// A host-local component binding, not a message's parent or a lifecycle span.
#[derive(Clone, Debug)]
pub struct WorkerTelemetry {
    owner: Arc<ComponentObservations>,
    scope: ExecutionScope,
}

impl Default for WorkerTelemetry {
    fn default() -> Self {
        Self::capture()
    }
}

impl WorkerTelemetry {
    pub fn capture() -> Self {
        Self {
            owner: ComponentObservations::current_or_disabled(),
            scope: ExecutionScope::capture().with_context(ExecutionContext::default()),
        }
    }

    /// Begin actual effect work, separately from the scope of the trace.
    pub fn reaction_work(&self) -> ReactionWork {
        ReactionWork::new(self.owner.clone(), ObservedOperation::Reaction)
    }

    /// Call after collecting a batch, immediately before its actual handling.
    pub fn reaction_batch_work(&self) -> ReactionWork {
        ReactionWork::new(self.owner.clone(), ObservedOperation::ReactionBatch)
    }

    pub async fn scope<T>(&self, future: impl Future<Output = T>) -> T {
        self.owner.scope(self.scope.scope(future)).await
    }

    pub fn reaction(
        &self,
        context: &ExecutionContext,
        change_count: usize,
    ) -> Result<WorkerObservation, TelemetryError> {
        self.scope.in_scope(|| {
            Ok(WorkerObservation(self.owner.begin(
                ObservedOperation::Reaction,
                context,
                OperationFields {
                    input_count: Some(1),
                    change_count: Some(change_count),
                    completion: Some("handled"),
                },
            )))
        })
    }

    pub fn reaction_batch<'a>(
        &self,
        contexts: impl IntoIterator<Item = &'a ExecutionContext>,
        input_count: usize,
        change_count: usize,
    ) -> Result<WorkerObservation, TelemetryError> {
        self.scope.in_scope(|| {
            Ok(WorkerObservation(self.owner.batch_operation(
                ObservedOperation::ReactionBatch,
                contexts,
                OperationFields {
                    input_count: Some(input_count),
                    change_count: Some(change_count),
                    completion: Some("handled"),
                },
            )))
        })
    }

    /// Call inside the receiving component's scope for each actual service unit.
    pub fn service_work(
        &self,
        context: &ExecutionContext,
    ) -> Result<WorkerObservation, TelemetryError> {
        self.scope.in_scope(|| {
            let operation = ObservedOperation::ServiceWork;
            let work = self.owner.begin(operation, context, Default::default());
            Ok(WorkerObservation(work))
        })
    }
}

/// A worker trace; successful effects are accounted separately by `ReactionWork`.
pub struct WorkerObservation(OperationObservation);

impl WorkerObservation {
    pub async fn run<T, E>(self, future: impl Future<Output = Result<T, E>>) -> Result<T, E> {
        self.0.run(future).await
    }
}

/// One local handling attempt. The position of what it handled is stored after `finish`.
pub struct ReactionWork {
    owner: Arc<ComponentObservations>,
    operation: ObservedOperation,
    started: Option<Instant>,
    finished: bool,
}

impl ReactionWork {
    fn new(owner: Arc<ComponentObservations>, operation: ObservedOperation) -> Self {
        let started = owner.start_work(operation);
        Self {
            owner,
            operation,
            started,
            finished: false,
        }
    }

    pub fn finish(&mut self, success: bool) {
        if !self.finished {
            self.finished = true;
            self.owner
                .finish_work(self.operation, self.started, usize::from(!success));
        }
    }
}

impl Drop for ReactionWork {
    fn drop(&mut self) {
        if !self.finished {
            self.owner.finish_work(self.operation, self.started, 2);
        }
    }
}
