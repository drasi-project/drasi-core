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

//! `GraphControl`: the handle that submits commands to the controller and waits for their replies.

use super::*;

pub(super) fn configuration_access(graph: &Graph, management_access: bool) -> GraphResult<()> {
    if !management_access
        && graph
            .management_protected
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(topology(
            "managed configuration must be changed through DrasiLib::apply_desired_state",
        ));
    }
    Ok(())
}

impl GraphControl {
    pub(super) async fn lifecycle_request<T>(
        &self,
        operation: &'static str,
        timeout: std::time::Duration,
        command: impl FnOnce(oneshot::Sender<GraphResult<T>>) -> Command,
    ) -> GraphResult<T> {
        let deadline = crate::graph::OperationDeadline::new(
            self.desired.borrow().id.clone(),
            operation,
            timeout,
        )?;
        self.lifecycle_request_until(&deadline, command).await
    }

    pub(in crate::graph::engine) async fn lifecycle_request_until<T>(
        &self,
        deadline: &crate::graph::OperationDeadline,
        command: impl FnOnce(oneshot::Sender<GraphResult<T>>) -> Command,
    ) -> GraphResult<T> {
        self.observe_control(deadline.operation())?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                deadline
                    .wait(
                        "queueing the lifecycle request",
                        false,
                        self.commands.send(command(reply)),
                    )
                    .await?
                    .map_err(|_| GraphError::ControllerClosed)?;
                deadline
                    .wait("awaiting component outcomes", true, result)
                    .await?
                    .map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    /// Start exactly the supplied components, independently of auto-start.
    ///
    /// Joins pending construction and binding and queues behind overlapping
    /// lifecycle/reconciliation work. A generation names its component, also when that has
    /// another object since; the one of a removed component is rejected. The report retains
    /// individual startup outcomes, including partial failures.
    pub async fn start_members(
        &self,
        members: BTreeMap<ComponentId, ComponentGeneration>,
    ) -> GraphResult<StartReport> {
        self.lifecycle_request("start", self.startup_timeout, |reply| {
            Command::StartMembers { members, reply }
        })
        .await
    }

    /// The instance starts: from here on the graph starts by itself what is to run, and that
    /// is what the definitions say.
    pub(crate) async fn instance_starts(&self) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        let sent = self.commands.send(Command::InstanceStarts { reply }).await;
        sent.map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)
    }

    /// The instance stops with these components. Which of them are to run stays, for its
    /// next start.
    pub(crate) async fn stop_members(
        &self,
        members: BTreeMap<ComponentId, ComponentGeneration>,
    ) -> GraphResult<StopReport> {
        self.lifecycle_request("stop", self.shutdown_timeout, |reply| {
            Command::StopMembers { members, reply }
        })
        .await
    }

    /// [`Self::reconcile_in_part`] with a whole configuration.
    #[cfg(test)]
    pub(crate) async fn reconcile_components(
        &self,
        previous: super::super::DesiredTopology,
        desired: super::super::DesiredTopology,
        bindings: super::super::TopologyBindings,
        activation: Option<crate::graph::instance::StartupCancellation>,
        delete_owned_resources: BTreeSet<ComponentId>,
        updates: BTreeMap<ComponentId, super::super::ComponentUpdateExecution>,
    ) -> GraphResult<reconcile::ReconciliationReport> {
        let all = (desired, super::super::ComesLater::default());
        self.reconcile_in_part(
            previous,
            all,
            bindings,
            activation,
            (delete_owned_resources, updates),
        )
        .await
    }

    /// Gives the graph `desired`. `comes_later` is what the accepted configuration has beside it.
    pub(crate) async fn reconcile_in_part(
        &self,
        previous: super::super::DesiredTopology,
        (desired, comes_later): (super::super::DesiredTopology, super::super::ComesLater),
        bindings: super::super::TopologyBindings,
        activation: Option<crate::graph::instance::StartupCancellation>,
        (delete_owned_resources, updates): (
            BTreeSet<ComponentId>,
            BTreeMap<ComponentId, super::super::ComponentUpdateExecution>,
        ),
    ) -> GraphResult<reconcile::ReconciliationReport> {
        self.passes(|reply| Command::ReconcileComponents {
            previous,
            desired,
            bindings,
            activation,
            delete_owned_resources,
            updates,
            comes_later,
            is_between: false,
            reply,
        })
        .await
    }

    /// While the graph is between two configurations: it tries again what failed, with
    /// `applied`, which is what it has.
    pub(crate) async fn tries_again_between(
        &self,
        applied: super::super::DesiredTopology,
        bindings: super::super::TopologyBindings,
        activation: Option<crate::graph::instance::StartupCancellation>,
    ) -> GraphResult<reconcile::ReconciliationReport> {
        self.passes(|reply| Command::ReconcileComponents {
            previous: applied.clone(),
            desired: applied,
            bindings,
            activation,
            delete_owned_resources: BTreeSet::new(),
            updates: BTreeMap::new(),
            comes_later: super::super::ComesLater::default(),
            is_between: true,
            reply,
        })
        .await
    }

    async fn passes(
        &self,
        pass: impl FnOnce(oneshot::Sender<GraphResult<reconcile::ReconciliationReport>>) -> Command,
    ) -> GraphResult<reconcile::ReconciliationReport> {
        self.observe_control("reconcile_components")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(pass(reply))
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    /// Opens an all-or-nothing change (rules 53 to 58): the graph has the nodes that it adds,
    /// which wait, and the new objects are built beside while it goes on with `previous`.
    ///
    /// Returns when the change is open. How far it is comes with
    /// [`GraphControl::subscribe_registry`]: the first failure for which the change has to
    /// be put back too.
    ///
    /// # Errors
    ///
    /// Returns why the graph does not take the change, which is not open then.
    pub(crate) async fn open_change(
        &self,
        revision: u64,
        [previous, accepted]: [super::super::DesiredTopology; 2],
        desired: super::super::DesiredTopology,
        bindings: super::super::TopologyBindings,
        updates: BTreeMap<ComponentId, super::super::ComponentUpdateExecution>,
    ) -> GraphResult<()> {
        let change = Box::new(open_change::ToOpen {
            revision,
            previous,
            accepted,
            desired,
            bindings,
            updates,
        });
        self.of_the_change(|reply| Command::OpenChange { change, reply })
            .await
    }

    /// Asks for the apply of the open change, which begins when all of it is prepared. The
    /// components that are to run start with it, until `activation` is cancelled.
    ///
    /// # Errors
    ///
    /// Returns an error when no change waits for its apply.
    pub(crate) async fn apply_change(
        &self,
        activation: Option<crate::graph::instance::StartupCancellation>,
    ) -> GraphResult<()> {
        self.of_the_change(|reply| Command::ApplyChange { activation, reply })
            .await
    }

    /// Asks for the put-back of the open change, in each of its phases. It has ended when a
    /// publication of the registry has no open change.
    ///
    /// # Errors
    ///
    /// Returns an error when no change is open.
    pub(crate) async fn put_back_change(&self) -> GraphResult<()> {
        self.of_the_change(|reply| Command::PutBackChange { reply })
            .await
    }

    /// Ends the open change, which is applied: the objects that it kept go. What the change
    /// removes comes with the next change of the graph.
    ///
    /// # Errors
    ///
    /// Returns an error when the change is not applied.
    pub(crate) async fn end_change(&self) -> GraphResult<()> {
        self.of_the_change(|reply| Command::EndChange { reply })
            .await
    }

    async fn of_the_change(
        &self,
        command: impl FnOnce(oneshot::Sender<GraphResult<()>>) -> Command,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        let sent = self.commands.send(command(reply)).await;
        sent.map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub(crate) async fn completed_updates(
        &self,
        expected: Vec<crate::management::ComponentUpdateCompletion>,
    ) -> GraphResult<Vec<crate::management::ComponentUpdateCompletion>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::CompletedUpdates { expected, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// Builds the new object of the component again, or disposes the old one again, and waits
    /// for [`Self::new_object_settles`].
    ///
    /// # Errors
    ///
    /// Returns the failure when it fails again, or the new object does.
    pub(crate) async fn retry_new_object(&self, component: &ComponentId) -> GraphResult<()> {
        let before = self.object_of(component);
        let (reply, result) = oneshot::channel();
        let retry = Command::RetryNewObject {
            component: component.clone(),
            reply,
        };
        let sent = self.commands.send(retry).await;
        sent.map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?;
        self.new_object_settles(component, before).await
    }

    /// The object that the component has now.
    pub(crate) fn object_of(&self, component: &ComponentId) -> Option<ComponentGeneration> {
        let observed = self.observed();
        let node = observed.components.get(component);
        node.map(|node| node.generation)
    }

    /// Waits until the graph does nothing more by itself for the component, which had the
    /// object `before` when a new one was asked for, or until the new one has failed.
    ///
    /// # Errors
    ///
    /// Returns why the new one could not be built, or has failed, or why the old one could not
    /// be stopped or disposed.
    pub(crate) async fn new_object_settles(
        &self,
        component: &ComponentId,
        before: Option<ComponentGeneration>,
    ) -> GraphResult<()> {
        let mut publications = self.subscribe_registry();
        loop {
            let publication = publications.borrow_and_update().clone();
            let Some(node) = publication.observed.components.get(component) else {
                return Ok(());
            };
            let object = publication.new_objects.get(component);
            // A failure of the object from before is no answer, except that it cannot be stopped.
            let is_new = Some(node.generation) != before;
            let failure = node.failure.as_ref().filter(|_| is_new);
            let starts =
                node.lifecycle == ComponentLifecycle::Running && !publication.flow.works(component);
            let goes_on = starts || crate::lib_core::api::is_changing(&publication, component);
            if failure.is_some() || !goes_on {
                let object =
                    object.and_then(|it| it.not_built.as_ref().or(it.not_disposed.as_ref()));
                let stalled = node.failure.as_ref().filter(|_| node.clean_up_failed());
                let failure = failure.or(object).or(stalled);
                return failure.map_or(Ok(()), |failure| {
                    Err(GraphError::Reported {
                        cause: failure.cause.clone(),
                    })
                });
            }
            let changed = publications.changed().await;
            changed.map_err(|_| GraphError::ControllerClosed)?;
        }
    }

    /// Waits until no component that failed is still to get its new object.
    pub(crate) async fn failed_are_switched(&self) -> GraphResult<()> {
        let mut publications = self.subscribe_registry();
        let switched = publications.wait_for(|publication| {
            !publication.new_objects.iter().any(|(id, object)| {
                let node = publication.observed.components.get(id);
                object.under_way
                    && object.switches_to.is_some()
                    && node.is_some_and(|node| node.failure.is_some())
            })
        });
        let switched = switched.await.map(drop);
        switched.map_err(|_| GraphError::ControllerClosed)
    }

    pub(crate) async fn confirm_updates(
        &self,
        completed: Vec<crate::management::ComponentUpdateCompletion>,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::ConfirmUpdates { completed, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// Waits until the controller has handled every request before this one,
    /// so that what it publishes shows them.
    pub(crate) async fn caught_up(&self) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::CaughtUp(reply))
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)
    }

    /// Park selected processing at safe boundaries without stopping instances.
    /// Incoming work from selected producers drains first; other input queues
    /// remain owned by the parked component. No external-effect drain is implied.
    pub async fn quiesce_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<Vec<ComponentId>> {
        self.lifecycle_request("quiesce", self.shutdown_timeout, |reply| Command::Quiesce {
            revision,
            selection,
            reply,
        })
        .await
    }

    pub fn observed(&self) -> Arc<ObservedGraph> {
        self.observed.borrow().clone()
    }

    pub(crate) fn assess_component_update(
        &self,
        component: &ComponentId,
        assess: impl FnOnce() -> anyhow::Result<drasi_contracts::contract::Loss>,
    ) -> GraphResult<drasi_contracts::contract::Loss> {
        super::super::execution::GraphIdentity {
            graph: self.desired.borrow().id.clone(),
            run_epoch: self.observed.borrow().run_epoch,
            phase: FailurePhase::Validation,
        }
        .call(|| {
            assess().map_err(|source| GraphError::Validation {
                component: component.clone(),
                source,
            })
        })
    }

    pub fn subscribe_observed(&self) -> watch::Receiver<Arc<ObservedGraph>> {
        self.observed.clone()
    }

    pub fn desired_snapshot(&self) -> Arc<GraphSnapshot> {
        self.desired.borrow().clone()
    }

    pub async fn deployment_report(&self) -> GraphResult<DeploymentReport> {
        let deadline = crate::graph::OperationDeadline::new(
            self.desired.borrow().id.clone(),
            "deployment",
            self.startup_timeout,
        )?;
        deadline.wait("awaiting deployment outcomes", true, async {
            let mut observed = self.observed.clone();
            let snapshot = tokio::select! {
                biased;
                result = observed.wait_for(|value| value.deployment.is_some()) => result.map_err(|_| GraphError::ControllerClosed)?,
                _ = self.commands.closed() => return Err(GraphError::ControllerClosed),
            };
            snapshot.deployment.as_deref().cloned().ok_or(GraphError::ControllerClosed)
        }).await?
    }

    pub async fn startup_report(&self) -> GraphResult<StartReport> {
        let deadline = crate::graph::OperationDeadline::new(
            self.desired.borrow().id.clone(),
            "startup",
            self.startup_timeout,
        )?;
        deadline.wait("awaiting startup outcomes", true, async {
            let mut observed = self.observed.clone();
            let snapshot = tokio::select! {
                biased;
                result = observed.wait_for(|value| value.startup.is_some()) => result.map_err(|_| GraphError::ControllerClosed)?,
                _ = self.commands.closed() => return Err(GraphError::ControllerClosed),
            };
            snapshot.startup.as_deref().cloned().ok_or(GraphError::ControllerClosed)
        }).await?
    }

    pub async fn start_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<StartReport> {
        self.request_start(revision, selection, false).await
    }

    /// Start selected components explicitly, independently of auto-start defaults.
    ///
    /// This revision-scoped request rejects overlapping lifecycle/reconciliation
    /// work. Use [`Self::start_members`] to queue a group start.
    pub async fn start_requested(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<StartReport> {
        self.request_start(revision, selection, true).await
    }

    pub(super) async fn request_start(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
        force: bool,
    ) -> GraphResult<StartReport> {
        self.lifecycle_request("start", self.startup_timeout, |reply| Command::Start {
            revision,
            selection,
            force,
            reply,
        })
        .await
    }

    /// The limit of a shutdown of this graph that begins now.
    pub(crate) fn shutdown_deadline(&self) -> GraphResult<crate::graph::OperationDeadline> {
        let graph = self.desired.borrow().id.clone();
        crate::graph::OperationDeadline::new(graph, "shutdown", self.shutdown_timeout)
    }

    /// The driver, unlike a public waiter, must keep owning an accepted drain
    /// after the caller's shutdown deadline. Callback budgets still apply.
    pub(crate) async fn stop_for_shutdown(
        &self,
        revision: GraphRevision,
    ) -> GraphResult<StopReport> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::StopForShutdown { revision, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub async fn set_lifecycle_policy(
        &self,
        revision: GraphRevision,
        component: ComponentId,
        policy: LifecyclePolicy,
    ) -> GraphResult<GraphRevision> {
        self.observe_control("set_lifecycle_policy")?
            .run_control(async {
                self.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::Policy {
                        revision,
                        component,
                        policy,
                        management_access: self.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }
}
