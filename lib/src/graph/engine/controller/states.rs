// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! State of the operation groups in flight: starts, stops, drains and their replies.

use super::*;

/// The reason and state intent of a Dispose, fixed by its first attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::graph::engine) struct Retirement {
    pub(in crate::graph::engine) reason: crate::graph::DisposeReason,
    pub(in crate::graph::engine) intent: crate::graph::StateIntent,
}

impl Retirement {
    pub(in crate::graph::engine) fn preserve(reason: crate::graph::DisposeReason) -> Self {
        Self {
            reason,
            intent: crate::graph::StateIntent::Preserve,
        }
    }
}

/// Builds lifecycle hook contexts for one graph operation. The token is
/// cancelled when the operation fails, times out or is aborted.
#[derive(Clone)]
pub(super) struct HookScopes {
    pub(super) component: Arc<str>,
    pub(super) generation: u64,
    pub(super) epoch: u64,
    pub(super) token: crate::graph::CancellationToken,
}

impl HookScopes {
    pub(super) fn scope(
        &self,
        hook: &str,
        deadline: tokio::time::Instant,
    ) -> crate::graph::OperationScope {
        crate::graph::OperationScope::new(
            format!(
                "{}/{}/{}/{hook}",
                self.component, self.generation, self.epoch
            ),
            self.component.clone(),
            self.generation,
            Some(deadline),
            self.token.clone(),
        )
    }

    /// Dispose retries keep one operation ID.
    pub(super) fn dispose_scope(
        &self,
        deadline: tokio::time::Instant,
    ) -> crate::graph::OperationScope {
        crate::graph::OperationScope::new(
            format!("{}/{}/dispose", self.component, self.generation),
            self.component.clone(),
            self.generation,
            Some(deadline),
            self.token.clone(),
        )
    }

    pub(super) fn after(timeout: std::time::Duration) -> tokio::time::Instant {
        tokio::time::Instant::now() + timeout
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Create,
    Reconfigure,
    Start,
    Process,
    Stop,
    Dispose,
}

impl Operation {
    pub(super) fn is_cleanup(self) -> bool {
        matches!(self, Self::Stop | Self::Dispose)
    }

    pub(super) fn phase(self) -> FailurePhase {
        match self {
            Self::Create | Self::Reconfigure => FailurePhase::Creation,
            Self::Start => FailurePhase::Activation,
            Self::Process => FailurePhase::Processing,
            Self::Stop => FailurePhase::Stop,
            Self::Dispose => FailurePhase::Removal,
        }
    }

    pub(super) fn action(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Reconfigure => "reconfigure",
            Self::Start => "start",
            Self::Process => "process",
            Self::Stop => "stop",
            Self::Dispose => "dispose",
        }
    }
}

pub(super) struct Active {
    // Publish a pre-bind failure before revoking its pending activation.
    pub(super) _admission_activation: Option<crate::graph::pipe::qos::AdmissionActivation>,
    pub(super) epoch: OperationEpoch,
    pub(super) operation: Operation,
    pub(super) abort: AbortHandle,
    pub(super) quiesce: watch::Sender<bool>,
    pub(super) pause_component: Arc<std::sync::atomic::AtomicBool>,
    /// Set by a terminal stop to abandon sends that a stopped subscriber cannot accept.
    pub(super) released_sends: Arc<std::sync::atomic::AtomicBool>,
    pub(super) outputs: Vec<(usize, Arc<super::super::FlowProgress>)>,
    pub(super) reply: Option<oneshot::Sender<GraphResult<()>>>,
}

pub(in crate::graph::engine) struct Completion {
    pub(super) index: usize,
    pub(super) generation: ComponentGeneration,
    pub(super) epoch: OperationEpoch,
    pub(super) operation: Operation,
    pub(super) result: Result<GraphResult<()>, Aborted>,
}

pub(super) struct Starting {
    pub(super) revision: GraphRevision,
    pub(super) selected: BTreeSet<usize>,
    pub(super) pending: BTreeSet<usize>,
    pub(super) outcomes: BTreeMap<ComponentId, StartOutcome>,
    pub(super) reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
    pub(super) force: BTreeSet<usize>,
    pub(super) cancellation: Option<crate::graph::instance::StartupCancellation>,
    pub(super) stop_after_rebuild: bool,
    pub(super) rebuild_query: Option<ComponentId>,
}

#[derive(Clone)]
pub(super) struct PendingActivation {
    pub(super) force: bool,
    pub(super) cancellation: Option<crate::graph::instance::StartupCancellation>,
}

impl From<bool> for PendingActivation {
    fn from(force: bool) -> Self {
        Self {
            force,
            cancellation: None,
        }
    }
}

impl Starting {
    pub(super) fn intent(&self, index: usize) -> PendingActivation {
        PendingActivation {
            force: self.force.contains(&index),
            cancellation: self.cancellation.clone(),
        }
    }
}

pub(super) struct Stopping {
    pub(super) revision: GraphRevision,
    pub(super) selected: BTreeSet<usize>,
    pub(super) pending: BTreeSet<usize>,
    pub(super) outcomes: BTreeMap<ComponentId, StopOutcome>,
    pub(super) reply: StopReply,
}

pub(super) enum StopReply {
    Graceful(oneshot::Sender<GraphResult<StopReport>>),
    Forced {
        interrupted: BTreeMap<ComponentId, ComponentFailure>,
        reply: oneshot::Sender<GraphResult<crate::graph::ForceCancellationReport>>,
    },
}

impl StopReply {
    pub(super) fn send(self, cleanup: StopReport) {
        match self {
            Self::Graceful(reply) => {
                let _ = reply.send(Ok(cleanup));
            }
            Self::Forced { interrupted, reply } => {
                let _ = reply.send(Ok(crate::graph::ForceCancellationReport {
                    revision: cleanup.revision,
                    summary: if interrupted.is_empty() {
                        cleanup.summary
                    } else {
                        OperationSummary::CompletedWithFailures
                    },
                    interrupted,
                    cleanup,
                }));
            }
        }
    }
}

pub(super) enum DrainReply {
    Stop(oneshot::Sender<GraphResult<StopReport>>),
    Quiesce(oneshot::Sender<GraphResult<Vec<ComponentId>>>),
}

impl DrainReply {
    pub(super) fn reject(self, error: GraphError) {
        match self {
            Self::Stop(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Quiesce(reply) => {
                let _ = reply.send(Err(error));
            }
        }
    }
}

pub(super) struct Draining {
    pub(super) feedback: Option<FeedbackDrain>,
    pub(super) id: u64,
    pub(super) selected: BTreeSet<usize>,
    pub(super) pending: BTreeSet<usize>,
    pub(super) waiting: BTreeMap<usize, AbortHandle>,
    pub(super) deadline: tokio::time::Instant,
    pub(super) reply: DrainReply,
}

pub(super) struct FeedbackDrain {
    pub(super) producers: BTreeSet<usize>,
    pub(super) waiting: Option<AbortHandle>,
    pub(super) sealed: bool,
}

impl Drop for FeedbackDrain {
    fn drop(&mut self) {
        if let Some(waiting) = &self.waiting {
            waiting.abort();
        }
    }
}

pub(in crate::graph::engine) struct DrainCompletion {
    pub(super) group: u64,
    pub(super) index: Option<usize>,
    pub(super) result: GraphResult<()>,
}

pub(in crate::graph::engine) struct ControlCompletion {
    pub(super) component: ComponentId,
    pub(super) generation: ComponentGeneration,
    pub(super) result: Result<anyhow::Result<()>, Aborted>,
    pub(super) next: Option<PeerDriver>,
}

#[derive(Default)]
pub(in crate::graph::engine) struct ExecutionTasks {
    pub(super) nodes: Arc<super::super::execution::Tasks<Completion>>,
    pub(super) controls: Arc<super::super::execution::Tasks<ControlCompletion>>,
    pub(super) drains: Arc<super::super::execution::Tasks<DrainCompletion>>,
    pub(in crate::graph::engine) resources: super::super::resource_tasks::ResourceTasks,
    pub(super) preparations: Arc<super::super::execution::Tasks<GraphResult<reconcile::Prepared>>>,
    pub(super) pipes: Arc<super::super::execution::Tasks<GraphResult<ProvidedBinding>>>,
    pub(super) retirements: Arc<super::super::execution::Tasks<GraphResult<()>>>,
}

impl ExecutionTasks {
    pub(in crate::graph::engine) fn cancel(&self) {
        self.nodes.cancel_processing();
        self.controls.cancel();
        self.drains.cancel();
        self.resources.cancel_construction();
        self.preparations.cancel();
        self.pipes.cancel();
    }

    pub(in crate::graph::engine) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
            && self.controls.is_empty()
            && self.drains.is_empty()
            && self.resources.is_empty()
            && self.preparations.is_empty()
            && self.pipes.is_empty()
            && self.retirements.is_empty()
    }
}
