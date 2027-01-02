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

use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures::{future::BoxFuture, FutureExt};
use tokio::sync::{mpsc, watch};

mod addition;
mod controller;
mod execution;
mod identity;
pub use addition::ComponentHandle;
pub use identity::ComponentConflict;
mod registry;
mod resource_tasks;
mod resources;
pub(crate) use controller::{lost_inputs, Asked, OpenChangePhase};
pub(crate) use registry::GraphRegistrySnapshot;
mod specification;
#[cfg(test)]
mod tests;
mod topology;
mod update_plan;
use super::component_type::TypeDescription;
pub use controller::reconcile::{DesiredMutation, ReconciliationPreview, ReconciliationReport};
pub(crate) use specification::{
    configuration_settings, refused_at_placeholder, ComponentUpdateExecution, CreationCheck,
    CreationCheckSlot, ResourceRequirement,
};
pub use specification::{
    ComponentCreationError, ComponentSpecification, ConfigurationField, ConfigurationResolver,
    ConfigurationResolverResource, ConfigurationSchema, ConfigurationType, ConfigurationValue,
    ImplementationIdentity, PluginIdentity, ResourceCleanup, ResourceConstructor, ResourceHandle,
    ResourceOwnership, ResourcePurpose, ResourceSpecification,
};
pub(crate) use topology::{Awaited, LogOfGraph};
pub use topology::{
    AwaitedPart, BindingToken, ComponentConstruction, ComponentTypeRegistry, DesiredComponent,
    DesiredRelationship, DesiredTopology, TopologyBindings, DESIRED_TOPOLOGY_VERSION,
};
pub(crate) use update_plan::{
    follows_its_provider, other_ports, plan_by_loss, ports_change, same_inputs, GraphOfChange,
};

use super::{
    validate_connection, validate_identifier, ComponentDescriptor, ComponentGeneration,
    ComponentId, ComponentName, ContractError, ExecutionContext, GraphRevision, LifecyclePolicy,
    ObservedGraph, OutputProgress, PortDescriptor, PortDirection, PortId, PortKind,
    ReactionCompletion, RelationshipPolicy, ResourceId, StreamId,
};

mod builder;
mod control;
mod error;
mod node;
mod run;
mod snapshot;
mod validation;

pub use builder::GraphBuilder;
use builder::*;
pub use control::GraphControl;
pub use drasi_contracts::ComponentRole;
pub use error::GraphError;
pub(crate) use error::GraphResult;
use node::*;
pub use run::GraphRun;
pub use snapshot::{EdgeDefinition, Endpoint, GraphSnapshot, GraphState, NodeSnapshot};
use validation::*;

/// Where an instance gives its graph the time limit of its shutdown. It is empty for a graph
/// without an instance, and before the instance shuts down.
pub(crate) type ShutdownDeadline = Arc<std::sync::Mutex<Option<super::OperationDeadline>>>;

/// Returns when the graph is cancelled.
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|cancelled| *cancelled).await;
}

/// Authoritative DAG runtime, usable standalone or owned by [`crate::DrasiLib`].
///
/// `start` deploys and requests automatic startup in a caller-polled run; `run`
/// deploys without automatic activation and keeps its command controller open.
/// No graph worker is spawned. Drive the scope with `.await`, `join!`, or
/// `select!`; merely constructing it does not run components.
/// A failed start does not stop independently activated components. The control handle exposes per-item outcomes.
/// Instance leases serialize mutable calls without holding a mutex across await.
///
/// Only natural drain followed by successful stop permits a new run. Boxes and
/// stream high-watermarks are retained.
/// Failed component activation can be explicitly stopped and retried through the
/// controller; no automatic retry or rollback is implied. Dropping a run
/// requests cancellation. The graph retains actual tasks, instance
/// leases and join handles until `shutdown().await` completes cleanup. A panic
/// quarantines the construction generation even after a successful stop.
/// Components owning external workers must retain and join them in their hooks.
pub struct Graph {
    snapshot: GraphSnapshot,
    // Stable runtime indices survive compact desired snapshots and removals.
    nodes: Vec<NodeSnapshot>,
    components: Vec<Arc<controller::InstanceSlot>>,
    component_types: BTreeMap<ImplementationIdentity, Arc<dyn TypeDescription>>,
    next_generation: u64,
    next_binding_generation: u64,
    next_resource_generation: u64,
    order: Vec<usize>,
    ids: BTreeMap<ComponentId, usize>,
    observed: watch::Sender<Arc<ObservedGraph>>,
    desired: watch::Sender<Arc<GraphSnapshot>>,
    state: watch::Sender<GraphState>,
    cleanup_timeout: Duration,
    activation_timeout: Duration,
    construction_timeout: Duration,
    resource_construction_timeout: Duration,
    startup_timeout: Duration,
    shutdown_timeout: Duration,
    /// The time limit of the shutdown of the instance that the end of a run counts in.
    shutdown_deadline: ShutdownDeadline,
    /// When the graph last tried each component again by itself.
    retry_times: BTreeMap<ComponentId, chrono::DateTime<chrono::Utc>>,
    /// What the lines in the logs of the components have said.
    told: controller::Told,
    /// The components whose next retry was asked for: it is made whatever
    /// the count, and starts the count again.
    retry_requests: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
    resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pending_resource_cleanup: BTreeMap<ResourceId, ResourceHandle>,
    registry: watch::Sender<Arc<GraphRegistrySnapshot>>,
    inspector: super::GraphInspector,
    execution_scope: Arc<str>,
    observability: crate::observability::RuntimeObservability,
    rejected_resources: Vec<Arc<addition::RejectedResources>>,
    pending_metadata: BTreeMap<ComponentId, controller::Command>,
    pending_exclusive_commands: std::collections::VecDeque<controller::Command>,
    /// A graph that is not of an instance always runs.
    instance_runs: bool,
    /// The components that the graph is about to start by itself.
    due_starts: im::OrdSet<ComponentId>,
    /// What the registry has of the new and the old objects of the components.
    new_objects: im::OrdMap<ComponentId, controller::NewObject>,
    /// What the registry has of the updates that an object is still to answer.
    to_answer: im::OrdMap<ComponentId, Arc<str>>,
    /// What the driver of the instance reads of the all-or-nothing change that is open.
    open_change: Option<Arc<controller::OpenChangeStatus>>,
    /// The components that the graph does not have and whose data can be there: an earlier
    /// program can have built each, or its object left the graph and was not told `Erase`.
    left_data: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
    /// The components that were still to leave when the controller ended, and whose removal
    /// erases their data.
    to_erase: BTreeSet<ComponentId>,
    /// What the registry has of the components that wait for a removal which cannot end.
    held_back: Arc<BTreeMap<ComponentId, registry::HeldBack>>,
    metadata_changes: registry::MetadataChanges,
    management_protected: Arc<std::sync::atomic::AtomicBool>,
    allow_external_component_ids: bool,
    /// Check point 2 at each build (5.5), installed by configuration
    /// management.
    creation_check: specification::CreationCheckSlot,
    tasks: Arc<controller::ExecutionTasks>,
    /// The data between the components.
    data_flow: controller::DataFlow,
}

impl Graph {
    pub(crate) fn set_component_identity_policy(&mut self, allow_external: bool) {
        self.allow_external_component_ids = allow_external;
    }

    /// The graph is of an instance that does not run yet, so it starts nothing by itself.
    pub(crate) fn waits_for_the_instance(&mut self) {
        controller::instance_stops(self);
    }

    pub(crate) fn shutdown_deadline(&self) -> ShutdownDeadline {
        self.shutdown_deadline.clone()
    }

    /// Shares the slot of the check each build of a component makes
    /// (check point 2, 5.5).
    pub(crate) fn set_creation_check(&mut self, slot: specification::CreationCheckSlot) {
        self.creation_check = slot;
    }
}

impl Graph {
    pub(crate) fn set_execution_scope(&mut self, scope: Arc<str>) {
        self.execution_scope = scope;
    }
    pub fn inspector(&self) -> super::GraphInspector {
        self.inspector.clone()
    }

    pub fn telemetry(&self) -> &crate::observability::GraphTelemetry {
        &self.observability.telemetry
    }

    pub fn builder(id: impl Into<Arc<str>>) -> GraphBuilder {
        GraphBuilder {
            id: id.into(),
            telemetry: crate::observability::TelemetryOptions::default(),
            resolved_telemetry: None,
            logging: None,
            components: Vec::new(),
            edges: Vec::new(),
            streams: Vec::new(),
            cleanup_timeout: super::DEFAULT_CLEANUP_TIMEOUT,
            activation_timeout: super::DEFAULT_ACTIVATION_TIMEOUT,
            construction_timeout: super::DEFAULT_CONSTRUCTION_TIMEOUT,
            resource_construction_timeout: super::DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
            startup_timeout: super::DEFAULT_STARTUP_TIMEOUT,
            shutdown_timeout: super::DEFAULT_SHUTDOWN_TIMEOUT,
            retry_limit: super::DEFAULT_RETRY_LIMIT,
            graph_clock: None,
            lifecycle_policies: BTreeMap::new(),
            relationship_policies: BTreeMap::new(),
            resources: BTreeMap::new(),
            resource_configurations: BTreeMap::new(),
            resource_dependencies: BTreeMap::new(),
            resource_handles: BTreeMap::new(),
            resource_constructors: BTreeMap::new(),
            unbound_relationships: Vec::new(),
        }
    }

    /// Create an empty graph whose controller can accept individual additions.
    /// Use `run()` to keep it open while adding nodes and connecting their ports.
    pub fn empty(id: impl Into<Arc<str>>) -> GraphResult<Self> {
        Self::builder(id).build()
    }

    pub fn snapshot(&self) -> &GraphSnapshot {
        &self.snapshot
    }

    pub fn state(&self) -> GraphState {
        *self.state.borrow()
    }

    pub fn observed(&self) -> Arc<ObservedGraph> {
        self.observed.borrow().clone()
    }

    /// Exclusive borrowing prevents duplicate concurrent starts at compile time.
    /// Terminal states also reject starts at runtime without altering resources.
    /// Finite, successful work completes naturally. Component failures remain in
    /// observations with live inspection/control, even if no runnable work remains;
    /// use the control handle to repair, stop, or explicitly cancel the scope.
    /// Successful completion stops components but retains their initialized
    /// objects for another run. Call `dispose()` after the last run.
    ///
    /// ```compile_fail
    /// # use drasi_lib::graph::Graph;
    /// fn duplicate(graph: &mut Graph) {
    ///     let first = graph.start().unwrap();
    ///     let second = graph.start(); // cannot borrow graph twice
    ///     drop(first);
    /// }
    /// ```
    pub fn start(&mut self) -> GraphResult<GraphRun<'_>> {
        self.open_run(true)
    }

    /// Drive deployment and live commands without automatically starting components.
    /// The controller remains available until explicitly cancelled.
    pub fn run(&mut self) -> GraphResult<GraphRun<'_>> {
        self.open_run(false)
    }

    /// Publishes the current desired snapshot and keeps the component-name
    /// telemetry in step with it (every add, removal and rename publishes).
    pub(super) fn publish_desired(&mut self) {
        self.desired.send_replace(Arc::new(self.snapshot.clone()));
        self.sync_component_names();
    }

    fn sync_component_names(&self) {
        self.observability
            .telemetry
            .sync_component_names(self.snapshot.nodes.iter().map(|node| {
                (
                    crate::observability::ScopedComponent::described(
                        node.role,
                        &node.descriptor,
                        self.snapshot
                            .specifications
                            .get(node.descriptor.id())
                            .map(|specification| specification.implementation.name.as_ref()),
                    ),
                    node.name.to_string(),
                )
            }));
    }

    fn open_run(&mut self, auto_start: bool) -> GraphResult<GraphRun<'_>> {
        let state = self.state();
        if !matches!(state, GraphState::Ready | GraphState::Completed) {
            return Err(GraphError::InvalidState { state });
        }
        self.state = watch::channel(GraphState::Starting).0;
        let mut observed = (*self.observed()).clone();
        observed.run_epoch = observed
            .run_epoch
            .checked_add(1)
            .ok_or_else(|| GraphError::internal("graph run epoch exhausted"))?;
        observed.startup = None;
        observed.deployment = None;
        self.observed = watch::channel(Arc::new(observed)).0;
        self.inspector
            .publish(self.desired.borrow().clone(), self.observed());
        self.desired = watch::channel(Arc::new(self.snapshot.clone())).0;
        self.sync_component_names();
        registry::publish(self);
        let (cancel, cancellation) = watch::channel(false);
        let (commands, receiver) = controller::command_channel();
        let control = GraphControl {
            telemetry: self.observability.telemetry.clone(),
            startup_timeout: self.startup_timeout,
            shutdown_timeout: self.shutdown_timeout,
            cancel,
            commands,
            observed: self.observed.subscribe(),
            desired: self.desired.subscribe(),
            inspector: self.inspector.clone(),
            registry: self.registry.subscribe(),
            retry_requests: self.retry_requests.clone(),
            left_data: self.left_data.clone(),
            management_protected: self.management_protected.clone(),
            management_access: false,
            allow_external_component_ids: self.allow_external_component_ids,
            name_editor: None,
        };
        let state = self.state.clone();
        let observed = self.observed.clone();
        let inspector = self.inspector.clone();
        let registry = self.registry.clone();
        let tasks = self.tasks.clone();
        Ok(GraphRun {
            future: Some(self.execute(cancellation, receiver, auto_start).boxed()),
            control,
            state,
            finished: false,
            observed,
            inspector,
            registry,
            tasks,
        })
    }

    /// Await remaining async stop hooks after a dropped run/failed cleanup.
    /// This does not roll back state or make the graph restartable. Repeated
    /// calls after successful cleanup do not call stop twice. Retrying a failed
    /// stop explicitly asks the implementor to finish its incomplete cleanup.
    pub async fn shutdown(&mut self) -> GraphResult<()> {
        let deadline = super::OperationDeadline::new(
            self.snapshot.id.clone(),
            "shutdown",
            self.shutdown_timeout,
        )?;
        self.shutdown_until(&deadline).await
    }

    async fn shutdown_until(&mut self, deadline: &super::OperationDeadline) -> GraphResult<()> {
        if !controller::needs_cleanup(self)? {
            if self.state() == GraphState::CleanupRequired {
                self.state.send_replace(GraphState::Cancelled);
            }

            return Ok(());
        }
        self.state.send_replace(GraphState::CleanupRequired);
        let errors = deadline
            .wait(
                "stopping graph components",
                true,
                controller::cleanup(self, true),
            )
            .await?;
        if errors.is_empty() {
            self.state.send_replace(GraphState::Cancelled);
            Ok(())
        } else {
            Err(GraphError::Cleanup {
                primary: None,
                errors,
            })
        }
    }

    /// Release graph-owned external resources after scoped component cleanup.
    /// Borrowed resources are never shut down. Failed cleanup remains registered.
    pub async fn dispose(&mut self) -> GraphResult<()> {
        let deadline = super::OperationDeadline::new(
            self.snapshot.id.clone(),
            "dispose",
            self.shutdown_timeout,
        )?;
        self.dispose_until(&deadline).await
    }

    /// [`Self::dispose`] with the time limit of an operation that it is a part of.
    pub(crate) async fn dispose_until(
        &mut self,
        deadline: &super::OperationDeadline,
    ) -> GraphResult<()> {
        self.shutdown_until(deadline).await?;
        // Every object is disposed. After this nothing writes to a store any more.
        deadline
            .wait("closing the data flow", true, self.data_flow.close())
            .await?;
        // The graph's components no longer exist once it is disposed.
        self.observability
            .telemetry
            .sync_component_names(std::iter::empty());
        self.state.send_replace(GraphState::CleanupRequired);
        let mut errors = Vec::new();
        for resources in &self.rejected_resources {
            let result = deadline
                .wait(
                    "releasing rejected resources",
                    true,
                    resources.dispose(&self.resource_handles, self.cleanup_timeout),
                )
                .await
                .and_then(|result| result);
            if let Err(error) = result {
                let expired = matches!(error, GraphError::LifecycleTimeout(_));
                errors.push(error);
                if expired {
                    return Err(GraphError::Cleanup {
                        primary: None,
                        errors,
                    });
                }
            }
        }
        self.rejected_resources
            .retain(|resources| !resources.complete());
        if !errors.is_empty() {
            return Err(GraphError::Cleanup {
                primary: None,
                errors,
            });
        }
        deadline
            .wait(
                "releasing graph resources",
                true,
                controller::dispose_resources(self),
            )
            .await??;
        self.state.send_replace(GraphState::Cancelled);
        Ok(())
    }

    async fn execute(
        &mut self,
        mut cancel: watch::Receiver<bool>,
        commands: controller::CommandReceiver,
        auto_start: bool,
    ) -> GraphResult<()> {
        let result = controller::run(self, &mut cancel, commands, auto_start).await;
        self.state.send_replace(GraphState::Stopping);
        let of_the_instance = self.shutdown_deadline.lock_recover().clone();
        let deadline = match of_the_instance {
            Some(deadline) => deadline,
            None => super::OperationDeadline::new(
                self.snapshot.id.clone(),
                "run cleanup",
                self.shutdown_timeout,
            )?,
        };
        let errors = match deadline
            .wait(
                "stopping graph components",
                true,
                controller::cleanup(self, result.is_err()),
            )
            .await
        {
            Ok(errors) => errors,
            Err(error) => vec![error],
        };
        if !errors.is_empty() {
            self.state.send_replace(GraphState::CleanupRequired);
            return Err(GraphError::Cleanup {
                primary: result.err().map(Box::new),
                errors,
            });
        }
        self.state.send_replace(match &result {
            Ok(()) => GraphState::Completed,
            Err(GraphError::Cancelled) => GraphState::Cancelled,
            Err(_) => GraphState::Failed,
        });
        result
    }
}

/// Optional collision-free ID convention for producers: stream namespace plus
/// big-endian sequence bytes. Opaque caller IDs are also accepted; callers retain
/// their uniqueness obligation. The runtime checks authoritative (stream, sequence)
/// with bounded per-port state, not an unbounded global logical-ID deduplication set.
pub use drasi_contracts::emission_id;
