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
    if graph.retirement_active() {
        return Err(GraphError::OperationInProgress);
    }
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

pub(super) fn component_configuration_access(
    graph: &Graph,
    management_access: bool,
    id: &ComponentId,
) -> GraphResult<()> {
    configuration_access(graph, management_access)?;
    if !management_access && graph.protected_components.contains(id) {
        return Err(topology(format!("component {id} is managed by DrasiLib")));
    }
    Ok(())
}

// INVARIANT: pending component addition
#[allow(clippy::expect_used)]
pub(super) fn addition_id(pending: &Option<super::super::ComponentAddition>) -> &ComponentId {
    pending
        .as_ref()
        .expect("pending component addition")
        .definition
        .descriptor
        .id()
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

    /// Explicitly interrupt selected work without a drain/rollback promise.
    /// The selection must include every registered user of the same actual
    /// resources. Interrupted generations remain quarantined after cleanup.
    /// This cannot preempt nonyielding synchronous code or a native fault.
    pub async fn force_cancel_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<crate::graph::ForceCancellationReport> {
        self.lifecycle_request("force cancellation", self.shutdown_timeout, |reply| {
            Command::ForceCancel {
                revision,
                selection,
                reply,
            }
        })
        .await
    }

    pub(crate) async fn retired_resources(
        &self,
    ) -> GraphResult<BTreeSet<super::super::ResourceId>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::RetiredResources(reply))
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)
    }

    #[cfg(test)]
    pub(crate) async fn gate_source_schema_initial_creation_for_test(
        &self,
        component: ComponentId,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::SourceSchemaCaptureTestGate {
                component,
                entered,
                release,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub(crate) async fn freeze_recovery(
        &self,
        resources: BTreeSet<super::super::ResourceId>,
        components: BTreeSet<ComponentId>,
        allow_processing_failure: bool,
    ) -> GraphResult<super::super::RecoveryFreeze> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::FreezeRecovery {
                resources,
                components,
                allow_processing_failure,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    pub async fn recovery_report(
        &self,
        requirement: crate::graph::RecoveryRequirement,
    ) -> GraphResult<crate::graph::RecoveryPathReport> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::RecoveryReport { requirement, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        response.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// Start exactly the supplied component generations, independently of auto-start.
    ///
    /// Joins pending construction and binding and queues behind overlapping
    /// lifecycle/reconciliation work. A retired or replaced generation is
    /// rejected rather than starting its replacement. The report retains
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

    pub(crate) async fn prepare_state_rebuild(
        &self,
        component: ComponentId,
    ) -> GraphResult<StartReport> {
        self.lifecycle_request("rebuild state", self.startup_timeout, |reply| {
            Command::PrepareStateRebuild { component, reply }
        })
        .await
    }

    pub(crate) async fn stop_members(
        &self,
        members: BTreeMap<ComponentId, ComponentGeneration>,
    ) -> GraphResult<StopReport> {
        self.lifecycle_request("stop", self.shutdown_timeout, |reply| {
            Command::StopMembers { members, reply }
        })
        .await
    }

    pub(crate) async fn reconcile_components(
        &self,
        previous: super::super::DesiredTopology,
        desired: super::super::DesiredTopology,
        bindings: super::super::TopologyBindings,
        activation: BTreeMap<ComponentId, crate::graph::instance::StartupCancellation>,
        delete_owned_resources: BTreeSet<ComponentId>,
        updates: BTreeMap<ComponentId, super::super::ComponentUpdateExecution>,
    ) -> GraphResult<reconcile::ReconciliationReport> {
        self.observe_control("reconcile_components")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::ReconcileComponents {
                        previous,
                        desired,
                        bindings,
                        activation,
                        delete_owned_resources,
                        updates,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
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

    /// The specification each of `components` was built from, for a stopped
    /// component that holds an update it applies when it next starts.
    pub(crate) async fn held_updates(
        &self,
        components: BTreeSet<ComponentId>,
    ) -> GraphResult<BTreeMap<ComponentId, Arc<crate::graph::ComponentSpecification>>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::HeldUpdates { components, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// For each of `components` whose object is idle, the producers that
    /// this constructed object has begun reading a starting state from: a
    /// reader that holds what it read of a producer's output, which a reset
    /// of that output waits to see rebuilt (7.3).
    pub(crate) async fn read_starting_states(
        &self,
        components: BTreeSet<ComponentId>,
    ) -> GraphResult<BTreeMap<ComponentId, BTreeSet<ComponentId>>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::ReadStartingStates { components, reply })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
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

    pub(crate) async fn protect_components(
        &self,
        components: BTreeSet<ComponentId>,
        resources: BTreeSet<super::super::ResourceId>,
    ) -> GraphResult<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::ProtectComponents {
                components,
                resources,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)?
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

    pub(crate) fn update_observations(&self) -> watch::Receiver<Arc<ObservedGraph>> {
        self.observed.clone()
    }

    pub(crate) fn assess_component_update(
        &self,
        component: &ComponentId,
        assess: impl FnOnce() -> anyhow::Result<crate::graph::ComponentUpdatePlan>,
    ) -> GraphResult<crate::graph::ComponentUpdatePlan> {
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

    /// Make a construction implementation available to waiting declarations.
    /// An existing identity may only be registered again with the same factory.
    pub async fn register_factory(
        &self,
        factory: Arc<dyn crate::graph::ComponentFactory>,
    ) -> GraphResult<()> {
        self.observe_control("register_factory")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::RegisterFactory { factory, reply })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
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
    /// work. Use [`Self::start_members`] to queue a generation-fenced group start.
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

    pub async fn stop_components(
        &self,
        revision: GraphRevision,
        selection: GraphSelection,
    ) -> GraphResult<StopReport> {
        self.lifecycle_request("stop", self.shutdown_timeout, |reply| Command::Stop {
            revision,
            selection,
            reply,
        })
        .await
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

    pub async fn report_health(
        &self,
        revision: GraphRevision,
        observation: HealthObservation,
    ) -> GraphResult<()> {
        self.observe_control("report_health")?
            .run_control(async {
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(Command::Health {
                        revision,
                        observation,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }
}
