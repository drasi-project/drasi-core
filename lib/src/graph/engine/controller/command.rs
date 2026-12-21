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

//! Commands sent to the controller task and the bounded channel that carries them.

use super::*;

pub(in crate::graph::engine) enum Command {
    RetiredResources(oneshot::Sender<BTreeSet<super::super::ResourceId>>),
    FreezeRecovery {
        resources: BTreeSet<super::super::ResourceId>,
        components: BTreeSet<ComponentId>,
        allow_processing_failure: bool,
        reply: oneshot::Sender<GraphResult<super::super::RecoveryFreeze>>,
    },
    #[cfg(test)]
    AutoStart,
    #[cfg(test)]
    SourceSchemaCaptureTestGate {
        component: ComponentId,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    Add {
        addition: super::super::ComponentAddition,
        created: bool,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<(ComponentId, ComponentGeneration)>>,
    },
    ReconcileComponents {
        previous: super::super::DesiredTopology,
        desired: super::super::DesiredTopology,
        bindings: super::super::TopologyBindings,
        activation: BTreeMap<ComponentId, crate::graph::instance::StartupCancellation>,
        delete_owned_resources: BTreeSet<ComponentId>,
        updates: BTreeMap<ComponentId, super::super::ComponentUpdateExecution>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
    },
    CompletedUpdates {
        expected: Vec<crate::management::ComponentUpdateCompletion>,
        reply: oneshot::Sender<GraphResult<Vec<crate::management::ComponentUpdateCompletion>>>,
    },
    ConfirmUpdates {
        completed: Vec<crate::management::ComponentUpdateCompletion>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    HeldUpdates {
        components: BTreeSet<ComponentId>,
        reply: oneshot::Sender<
            GraphResult<BTreeMap<ComponentId, Arc<crate::graph::ComponentSpecification>>>,
        >,
    },
    ReadStartingStates {
        components: BTreeSet<ComponentId>,
        reply: oneshot::Sender<GraphResult<BTreeMap<ComponentId, BTreeSet<ComponentId>>>>,
    },
    ProtectComponents {
        components: BTreeSet<ComponentId>,
        resources: BTreeSet<super::super::ResourceId>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ControlConnections {
        connections: Vec<(ComponentId, ComponentId)>,
        subscriptions: bool,
        subscriber: Option<(ComponentId, ComponentGeneration)>,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ControlHandler {
        component: ComponentId,
        generation: ComponentGeneration,
        handler: Arc<dyn crate::graph::ControlHandler>,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    RegisterFactory {
        factory: Arc<dyn crate::graph::ComponentFactory>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    HandleStart {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    HandleStop {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    StartMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    PrepareStateRebuild {
        component: ComponentId,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    StopMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    ReadinessPolicy {
        component: ComponentId,
        generation: ComponentGeneration,
        required: bool,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    Rename {
        component: ComponentId,
        generation: ComponentGeneration,
        name: ComponentName,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ObserveResources {
        component: ComponentId,
        generation: ComponentGeneration,
        bindings: Vec<(
            super::super::ResourceSpecification,
            super::super::ResourceHandle,
        )>,
    },
    ObservePlugin {
        component: ComponentId,
        generation: ComponentGeneration,
        plugin: super::super::PluginIdentity,
    },
    BindStream {
        component: ComponentId,
        generation: ComponentGeneration,
        port: PortId,
        stream: crate::graph::StreamId,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    Preview {
        revision: GraphRevision,
        changes: Vec<reconcile::DesiredMutation>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationPreview>>,
    },
    RecoveryReport {
        requirement: crate::graph::RecoveryRequirement,
        reply: oneshot::Sender<GraphResult<crate::graph::RecoveryPathReport>>,
    },
    Reconcile {
        preview: reconcile::ReconciliationPreview,
        bindings: super::super::TopologyBindings,
        management_access: bool,
        activation: Option<(ComponentId, crate::graph::instance::StartupCancellation)>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
    },
    Start {
        revision: GraphRevision,
        selection: GraphSelection,
        force: bool,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    Stop {
        revision: GraphRevision,
        selection: GraphSelection,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    StopForShutdown {
        revision: GraphRevision,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    ForceCancel {
        revision: GraphRevision,
        selection: GraphSelection,
        reply: oneshot::Sender<GraphResult<crate::graph::ForceCancellationReport>>,
    },
    Quiesce {
        revision: GraphRevision,
        selection: GraphSelection,
        reply: oneshot::Sender<GraphResult<Vec<ComponentId>>>,
    },
    Policy {
        revision: GraphRevision,
        component: ComponentId,
        policy: LifecyclePolicy,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<GraphRevision>>,
    },
    Health {
        revision: GraphRevision,
        observation: HealthObservation,
        reply: oneshot::Sender<GraphResult<()>>,
    },
}

impl Command {
    pub(super) fn rejected_resources(
        &self,
    ) -> Option<Arc<super::super::addition::RejectedResources>> {
        let (specifications, bindings) = match self {
            Self::ReconcileComponents {
                desired, bindings, ..
            } => (desired.resources.clone(), bindings),
            Self::Reconcile {
                preview, bindings, ..
            } => (preview.desired().resources.clone(), bindings),
            _ => return None,
        };
        super::super::addition::RejectedResources::new(specifications, &bindings.resources)
    }

    pub(super) fn reject(self, error: GraphError) {
        match self {
            Self::Add { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ReconcileComponents { reply, .. } | Self::Reconcile { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::FreezeRecovery { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HandleStart { reply, .. }
            | Self::StartMembers { reply, .. }
            | Self::PrepareStateRebuild { reply, .. }
            | Self::Start { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HandleStop { reply, .. }
            | Self::StopMembers { reply, .. }
            | Self::StopForShutdown { reply, .. }
            | Self::Stop { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ProtectComponents { reply, .. }
            | Self::ConfirmUpdates { reply, .. }
            | Self::ControlConnections { reply, .. }
            | Self::ControlHandler { reply, .. }
            | Self::RegisterFactory { reply, .. }
            | Self::ReadinessPolicy { reply, .. }
            | Self::Rename { reply, .. }
            | Self::BindStream { reply, .. }
            | Self::Health { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Preview { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::CompletedUpdates { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HeldUpdates { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ReadStartingStates { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::RecoveryReport { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Quiesce { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ForceCancel { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Policy { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::RetiredResources(_)
            | Self::ObserveResources { .. }
            | Self::ObservePlugin { .. } => {
                log::error!("Cannot service graph notification: {error}");
            }
            #[cfg(test)]
            Self::SourceSchemaCaptureTestGate { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            #[cfg(test)]
            Self::AutoStart => {
                log::error!("Cannot service graph notification: {error}");
            }
        }
    }
}

pub(super) const COMMAND_CAPACITY: usize = 64;

#[derive(Clone)]
pub(in crate::graph::engine) struct CommandSender {
    pub(super) regular: mpsc::Sender<ContextualCommand>,
    pub(super) construction: mpsc::Sender<ContextualCommand>,
}

pub(super) struct ContextualCommand {
    pub(super) command: Command,
    pub(super) context: crate::observability::ExecutionContext,
}

pub(in crate::graph::engine) struct CommandReceiver {
    pub(super) regular: mpsc::Receiver<ContextualCommand>,
    pub(super) construction: mpsc::Receiver<ContextualCommand>,
    pub(super) construction_first: bool,
    pub(super) context: crate::observability::ExecutionContext,
}

pub(in crate::graph::engine) fn command_channel() -> (CommandSender, CommandReceiver) {
    let (regular_tx, regular) = mpsc::channel(COMMAND_CAPACITY);
    let (construction_tx, construction) = mpsc::channel(COMMAND_CAPACITY);
    (
        CommandSender {
            regular: regular_tx,
            construction: construction_tx,
        },
        CommandReceiver {
            regular,
            construction,
            construction_first: false,
            context: Default::default(),
        },
    )
}

impl CommandSender {
    pub(super) fn channel(&self, command: &Command) -> &mpsc::Sender<ContextualCommand> {
        match command {
            Command::Add { .. } | Command::HandleStop { .. } => &self.construction,
            _ => &self.regular,
        }
    }

    pub(in crate::graph::engine) async fn send(
        &self,
        command: Command,
    ) -> Result<(), mpsc::error::SendError<Command>> {
        self.channel(&command)
            .send(ContextualCommand {
                command,
                context: crate::observability::ExecutionContext::current(),
            })
            .await
            .map_err(|error| mpsc::error::SendError(error.0.command))
    }

    pub(in crate::graph::engine) fn try_send(
        &self,
        command: Command,
    ) -> Result<(), mpsc::error::TrySendError<()>> {
        self.channel(&command)
            .try_send(ContextualCommand {
                command,
                context: crate::observability::ExecutionContext::current(),
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => mpsc::error::TrySendError::Full(()),
                mpsc::error::TrySendError::Closed(_) => mpsc::error::TrySendError::Closed(()),
            })
    }

    pub(in crate::graph::engine) async fn closed(&self) {
        self.regular.closed().await;
    }
}

impl CommandReceiver {
    pub(super) fn recv(&mut self) -> impl std::future::Future<Output = Option<Command>> + '_ {
        // Alternate ready queues without allowing a busy lane to starve another.
        futures::future::poll_fn(move |cx| {
            let (first, second) = if self.construction_first {
                (&mut self.construction, &mut self.regular)
            } else {
                (&mut self.regular, &mut self.construction)
            };
            let first_closed = match first.poll_recv(cx) {
                Poll::Ready(Some(command)) => {
                    self.construction_first = !self.construction_first;
                    self.context = command.context;
                    return Poll::Ready(Some(command.command));
                }
                Poll::Ready(None) => true,
                Poll::Pending => false,
            };
            match second.poll_recv(cx) {
                Poll::Ready(Some(command)) => {
                    self.context = command.context;
                    Poll::Ready(Some(command.command))
                }
                Poll::Ready(None) if first_closed => Poll::Ready(None),
                _ => Poll::Pending,
            }
        })
    }

    // Mutations wait in their bounded channel, not an unbounded side queue.
    // Independent additions and generation-fenced stops remain serviceable.
    #[cfg(test)]
    pub(super) async fn recv_during_construction(&mut self) -> Option<Command> {
        let command = self.construction.recv().await?;
        self.context = command.context;
        Some(command.command)
    }
}
