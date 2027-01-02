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
    /// The next object of the component begins again: the graph empties what it keeps for
    /// the component (G6). The object that goes is not told, because only a removal
    /// erases (P10).
    pub(in crate::graph::engine) loses_data: bool,
}

impl Retirement {
    pub(in crate::graph::engine) fn preserve(reason: crate::graph::DisposeReason) -> Self {
        Self {
            reason,
            intent: crate::graph::StateIntent::Preserve,
            loses_data: false,
        }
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
    /// Builds and initializes a staged object (`stage` in `spec/unit_change.qnt`).
    Stage,
    /// Disposes a staged object (`discard` in `spec/unit_change.qnt`).
    Discard,
}

impl Operation {
    /// Which of the two objects of the node the operation is on.
    pub(super) fn place(self) -> Place {
        match self {
            Self::Stage | Self::Discard => Place::Staged,
            Self::Create
            | Self::Reconfigure
            | Self::Start
            | Self::Process
            | Self::Stop
            | Self::Dispose => Place::Active,
        }
    }

    pub(super) fn is_cleanup(self) -> bool {
        matches!(self, Self::Stop | Self::Dispose | Self::Discard)
    }

    pub(super) fn phase(self) -> FailurePhase {
        match self {
            Self::Create | Self::Reconfigure | Self::Stage => FailurePhase::Creation,
            Self::Start => FailurePhase::Activation,
            Self::Process => FailurePhase::Processing,
            Self::Stop => FailurePhase::Stop,
            Self::Dispose | Self::Discard => FailurePhase::Removal,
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
            Self::Stage => "stage",
            Self::Discard => "discard",
        }
    }
}

pub(super) struct Active {
    pub(super) epoch: OperationEpoch,
    pub(super) operation: Operation,
    pub(super) abort: AbortHandle,
    /// The pause that the work was asked for is withdrawn: no `pause` hook comes when the
    /// work ends, and the component goes on.
    pub(super) withdrawn: Arc<std::sync::atomic::AtomicBool>,
    /// How the work is asked to end, and `None` while it is not.
    pub(super) asked: watch::Sender<Option<Ask>>,
    /// New settings for an object that works.
    pub(super) settings: mpsc::UnboundedSender<NewSettings>,
    /// The settings that this work was given last. The object has them, or is still to answer.
    pub(super) given: Option<GivenSettings>,
    pub(super) reply: Option<oneshot::Sender<GraphResult<()>>>,
}

/// New settings that an object was given while it works.
pub(super) struct GivenSettings {
    pub(super) update: Arc<str>,
    /// The answer, once the graph has stopped waiting for it.
    pub(super) late: Option<oneshot::Receiver<Option<anyhow::Error>>>,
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
    pub(super) by: StartedBy,
    /// What a person asked for this one component.
    pub(super) asked: Option<Asked>,
    /// The start waits for the runner until then, when it has for nothing else.
    pub(super) waits_until: Option<tokio::time::Instant>,
    /// It has waited for that long.
    pub(super) has_waited: bool,
    pub(super) cancellation: Option<crate::graph::instance::StartupCancellation>,
}

/// A start that is due. Whether it is carried out says the component
/// ([`crate::graph::ObservedComponent::to_run`]).
#[derive(Clone)]
pub(super) struct PendingActivation {
    pub(super) by: StartedBy,
    pub(super) cancellation: Option<crate::graph::instance::StartupCancellation>,
}

impl Default for PendingActivation {
    fn default() -> Self {
        Self {
            by: StartedBy::Graph,
            cancellation: None,
        }
    }
}

impl Starting {
    /// Whether the start waits for the runner still. That one has no room while the store of a
    /// logged graph is as far behind as it may be (L2), so the start waits for no longer than a
    /// hook may take. The graph has taken it then (P9), and the component says what it comes to.
    pub(super) fn waits_for_the_runner(&mut self, graph: &Graph) -> bool {
        let now = tokio::time::Instant::now();
        let until = self
            .waits_until
            .get_or_insert(now + graph.activation_timeout);
        self.has_waited |= *until <= now;
        !self.has_waited
    }

    pub(super) fn intent(&self) -> PendingActivation {
        PendingActivation {
            by: self.by,
            cancellation: self.cancellation.clone(),
        }
    }
}

pub(super) struct Stopping {
    pub(super) revision: GraphRevision,
    pub(super) selected: BTreeSet<usize>,
    pub(super) pending: BTreeSet<usize>,
    /// The members that failed since the stop was asked for, or that it had to force: the
    /// stop answers with this for them.
    pub(super) failed: BTreeMap<usize, ComponentFailure>,
    pub(super) outcomes: BTreeMap<ComponentId, StopOutcome>,
    pub(super) reply: oneshot::Sender<GraphResult<StopReport>>,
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
    pub(super) selected: BTreeSet<usize>,
    pub(super) pending: BTreeSet<usize>,
    /// The members of a stop that failed since it was asked for. The stop answers with
    /// their failures.
    pub(super) failed: BTreeMap<usize, ComponentFailure>,
    pub(super) deadline: tokio::time::Instant,
    /// It is the stop of the instance, and not of one component.
    pub(super) of_the_instance: bool,
    pub(super) reply: DrainReply,
}

#[derive(Default)]
pub(in crate::graph::engine) struct ExecutionTasks {
    pub(super) nodes: Arc<super::super::execution::Tasks<Completion>>,
    pub(in crate::graph::engine) resources: super::super::resource_tasks::ResourceTasks,
    pub(super) preparations: Arc<super::super::execution::Tasks<GraphResult<reconcile::Prepared>>>,
    pub(super) retirements: Arc<super::super::execution::Tasks<GraphResult<()>>>,
}

impl ExecutionTasks {
    pub(in crate::graph::engine) fn cancel(&self) {
        self.nodes.cancel_processing();
        self.resources.cancel_construction();
        self.preparations.cancel();
    }

    pub(in crate::graph::engine) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
            && self.resources.is_empty()
            && self.preparations.is_empty()
            && self.retirements.is_empty()
    }
}
