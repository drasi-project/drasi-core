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
    /// Answers when the controller has handled every request before this one.
    CaughtUp(oneshot::Sender<()>),
    #[cfg(test)]
    AutoStart,
    ReconcileComponents {
        previous: super::super::DesiredTopology,
        desired: super::super::DesiredTopology,
        bindings: super::super::TopologyBindings,
        /// Withdraws the starts that the change leads to.
        activation: Option<crate::graph::instance::StartupCancellation>,
        delete_owned_resources: BTreeSet<ComponentId>,
        updates: BTreeMap<ComponentId, super::super::ComponentUpdateExecution>,
        /// The components whose change says that it stops at once
        /// ([`reconcile::ReconciliationPreview::stops_at_once`]).
        at_once: BTreeSet<ComponentId>,
        /// `desired` is what the graph has between two configurations, and not the accepted
        /// one: it says nothing about who leaves.
        is_between: bool,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
    },
    /// Opens an all-or-nothing change.
    OpenChange {
        change: Box<super::open_change::ToOpen>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    /// The open change is to be applied as soon as it is prepared.
    ApplyChange {
        activation: Option<crate::graph::instance::StartupCancellation>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    PutBackChange {
        reply: oneshot::Sender<GraphResult<()>>,
    },
    EndChange {
        reply: oneshot::Sender<GraphResult<()>>,
    },
    CompletedUpdates {
        expected: Vec<crate::management::ComponentUpdateCompletion>,
        reply: oneshot::Sender<GraphResult<Vec<crate::management::ComponentUpdateCompletion>>>,
    },
    ConfirmUpdates {
        completed: Vec<crate::management::ComponentUpdateCompletion>,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    /// A person asks for a retry of the new object that could not be built, or of the
    /// `dispose` of the old one. Answers whether there is one.
    RetryNewObject {
        component: ComponentId,
        reply: oneshot::Sender<bool>,
    },
    /// The instance starts, before any of its components.
    InstanceStarts { reply: oneshot::Sender<()> },
    HandleStart {
        component: ComponentId,
        generation: ComponentGeneration,
        asked: Asked,
        another: Option<AnotherObject>,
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
    /// The instance stops, with these components. Which of them are to run stays.
    StopMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    Rename {
        component: ComponentId,
        generation: ComponentGeneration,
        name: ComponentName,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<()>>,
    },
    ObservePlugin {
        component: ComponentId,
        generation: ComponentGeneration,
        plugin: super::super::PluginIdentity,
    },
    Preview {
        revision: GraphRevision,
        changes: Vec<reconcile::DesiredMutation>,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationPreview>>,
    },
    Reconcile {
        preview: reconcile::ReconciliationPreview,
        bindings: super::super::TopologyBindings,
        management_access: bool,
        reply: oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>,
    },
    Start {
        revision: GraphRevision,
        selection: GraphSelection,
        force: bool,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    StopForShutdown {
        revision: GraphRevision,
        reply: oneshot::Sender<GraphResult<StopReport>>,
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
}

impl Command {
    pub(super) fn rejected_resources(
        &self,
    ) -> Option<Arc<super::super::addition::RejectedResources>> {
        let (specifications, bindings) = match self {
            Self::ReconcileComponents {
                desired, bindings, ..
            } => (desired.resources.clone(), bindings),
            Self::OpenChange { change, .. } => (change.desired.resources.clone(), &change.bindings),
            Self::Reconcile {
                preview, bindings, ..
            } => (preview.desired().resources.clone(), bindings),
            _ => return None,
        };
        super::super::addition::RejectedResources::new(specifications, &bindings.resources)
    }

    pub(super) fn reject(self, error: GraphError) {
        match self {
            Self::ReconcileComponents { reply, .. } | Self::Reconcile { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HandleStart { reply, .. }
            | Self::StartMembers { reply, .. }
            | Self::Start { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HandleStop { reply, .. }
            | Self::StopMembers { reply, .. }
            | Self::StopForShutdown { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::ConfirmUpdates { reply, .. }
            | Self::Rename { reply, .. }
            | Self::OpenChange { reply, .. }
            | Self::ApplyChange { reply, .. }
            | Self::PutBackChange { reply }
            | Self::EndChange { reply } => {
                let _ = reply.send(Err(error));
            }
            Self::Preview { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            // Who asked sees that the controller has ended.
            Self::RetryNewObject { .. } | Self::InstanceStarts { .. } => {}
            Self::CompletedUpdates { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Quiesce { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Policy { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::CaughtUp(_) | Self::ObservePlugin { .. } => {
                log::error!("Cannot service graph notification: {error}");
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

/// The answer of the controller to a command that was sent.
pub(in crate::graph::engine) struct Answer<'a, T> {
    channel: &'a mpsc::Sender<ContextualCommand>,
    answer: oneshot::Receiver<T>,
}

impl<T> Answer<'_, T> {
    /// Waits for it.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::ControllerClosed`] when the controller has ended without one.
    pub(in crate::graph::engine) async fn comes(mut self) -> GraphResult<T> {
        let answer = crate::answer::of(self.channel, &mut self.answer).await;
        answer.ok_or(GraphError::ControllerClosed)
    }
}

impl CommandSender {
    pub(super) fn channel(&self, command: &Command) -> &mpsc::Sender<ContextualCommand> {
        match command {
            Command::HandleStop { .. } => &self.construction,
            _ => &self.regular,
        }
    }

    /// Sends the command that `command` makes of a reply. Nothing else sends a command that has
    /// an answer, so nobody can wait for one that never comes ([`crate::answer::of`]).
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::ControllerClosed`] when the controller has ended.
    pub(in crate::graph::engine) async fn asks<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> GraphResult<Answer<'_, T>> {
        let (reply, answer) = oneshot::channel();
        let command = command(reply);
        let channel = self.channel(&command);
        let context = crate::observability::ExecutionContext::current();
        let sent = channel.send(ContextualCommand { command, context }).await;
        sent.map_err(|_| GraphError::ControllerClosed)?;
        Ok(Answer { channel, answer })
    }

    /// Asks the controller, and waits for its answer.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError::ControllerClosed`] when the controller has ended.
    pub(in crate::graph::engine) async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> GraphResult<T> {
        self.asks(command).await?.comes().await
    }

    /// Sends a command that has no answer, if there is room for it.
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
    // Independent additions and stops of components remain serviceable.
    #[cfg(test)]
    pub(super) async fn recv_during_construction(&mut self) -> Option<Command> {
        let command = self.construction.recv().await?;
        self.context = command.context;
        Some(command.command)
    }
}
