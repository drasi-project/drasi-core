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

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};

use futures::{future::BoxFuture, stream::FuturesUnordered, FutureExt, StreamExt};
use tokio::sync::{mpsc, watch};

mod addition;
mod configuration;
mod controller;
mod edge_delivery;
mod execution;
mod identity;
pub(crate) use addition::RejectedResources;
pub use addition::{ComponentAddition, ComponentHandle, RejectedAddition};
pub use configuration::{CapturedComponentConfiguration, GraphConfigurationSnapshot};
pub use identity::ComponentConflict;
mod input_progress;
mod port_progress;
pub(in crate::graph) use port_progress::is_after;
mod position_binding;
mod recovery;
mod registry;
mod resource_tasks;
mod resources;
mod retirement;
pub(crate) use registry::GraphRegistrySnapshot;
pub(crate) use retirement::RecoveryFreeze;
mod reaction_batching;
mod reaction_delivery;
mod specification;
#[cfg(test)]
mod tests;
mod topology;
mod update_plan;
pub use controller::reconcile::{DesiredMutation, ReconciliationPreview, ReconciliationReport};
pub(crate) use specification::{
    configuration_settings, kind_admits, literal_configuration, literal_setting,
    refused_at_placeholder, ComponentUpdateExecution, ConstructionBindings, CreationCheck,
    CreationCheckSlot,
};
pub use specification::{
    ComponentCreationError, ComponentFactory, ComponentSpecification, ComponentUpdateContext,
    ConfigurationField, ConfigurationResolver, ConfigurationResolverResource, ConfigurationSchema,
    ConfigurationType, ConfigurationValue, ConstructedComponent, ConstructionContext,
    DeclareContext, FactoryDescriptor, ImplementationIdentity, InputBinding, PluginIdentity,
    PortFormatAlternative, PortFormatCatalogue, PortPrimaries, ResourceCleanup,
    ResourceConstructor, ResourceHandle, ResourceOwnership, ResourcePurpose, ResourceRequirement,
    ResourceSpecification, PORT_FORMATS_KEY,
};
pub use topology::{
    AwaitedPart, BindingToken, ComponentConstruction, DesiredComponent, DesiredPipe,
    DesiredRelationship, DesiredTopology, FactoryRegistry, TopologyBindings,
    DESIRED_TOPOLOGY_VERSION,
};
pub use update_plan::{
    change_class, plan_for_change, resource_update_plan, specification_fallback,
    specification_fingerprints, state_rebuild, stored_configuration, takes_starting_state,
    UpdateSide, SPECIFICATION_FINGERPRINT_VERSION,
};
pub(crate) use update_plan::{comparable_inputs, replaced_state};

use super::{
    validate_connection, validate_identifier, validate_reaction_completion, validate_schema,
    ComponentDescriptor, ComponentGeneration, ComponentId, ComponentName, ContinuousModel,
    ContractError, Delivery, EnvelopeMessage, EnvelopeReceiver, EnvelopeSender, ExecutionContext,
    GraphRevision, InputEnvelope, InputMergePolicy, LifecyclePolicy, ObservedGraph, OutputEnvelope,
    OutputProgress, PipeCapabilities, PipeCapability, PipeControl, PipeError, PipeProvider,
    PipeRequirements, PortDescriptor, PortDirection, PortId, PortKind, Reaction,
    ReactionCompletion, RelationshipPolicy, ResourceId, SendFailure, Source, StreamId,
};

mod builder;
mod control;
mod emissions;
mod error;
mod flow;
mod node;
mod processing;
mod run;
mod snapshot;
mod validation;

pub use builder::GraphBuilder;
use builder::*;
pub use control::GraphControl;
pub use drasi_contracts::ComponentRole;
use emissions::*;
pub use error::{GraphError, GraphResult, PipeDefinitionError};
use flow::*;
use node::*;
use processing::*;
pub use run::GraphRun;
pub use snapshot::{
    EdgeDefinition, EdgeSnapshot, Endpoint, GraphSnapshot, GraphState, NodeSnapshot,
};
use validation::*;

mod state_lane;

/// Authoritative DAG runtime, usable standalone or owned by [`crate::DrasiLib`].
///
/// `start` deploys and requests automatic startup in a caller-polled run; `run`
/// deploys without automatic activation and keeps its command controller open.
/// No graph worker is spawned. Drive the scope with `.await`, `join!`, or
/// `select!`; merely constructing it does not run components.
/// A failed start does not stop independently activated components or turn its
/// bound outgoing pipes into EOF. The control handle exposes per-item outcomes.
/// Instance leases serialize mutable calls without holding a mutex across await.
///
/// Only natural drain followed by successful stop permits a new run. Boxes and
/// stream high-watermarks are retained; a fresh generation creates fresh pipes.
/// Failed component activation can be explicitly stopped and retried through the
/// controller; no automatic retry or rollback is implied. Dropping a run closes
/// its pipes and requests cancellation. The graph retains actual tasks, instance
/// leases and join handles until `shutdown().await` completes cleanup. A panic
/// quarantines the construction generation even after a successful stop.
/// Components owning external workers must retain and join them in their hooks.
pub struct Graph {
    feedback: Option<Arc<crate::graph::pipe::feedback::Activity>>,
    snapshot: GraphSnapshot,
    // Stable runtime indices survive compact desired snapshots and removals.
    nodes: Vec<NodeSnapshot>,
    edges: BTreeMap<usize, EdgeSnapshot>,
    components: Vec<Arc<controller::InstanceSlot>>,
    providers: BTreeMap<usize, Arc<dyn PipeProvider>>,
    factories: BTreeMap<ImplementationIdentity, Arc<dyn ComponentFactory>>,
    next_generation: u64,
    next_edge: usize,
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
    // How many times the graph tries a failed component again by itself
    // is published with its state (`ObservedGraph::retry_limit`).
    /// A failure this long after the graph's last retry of a component
    /// starts the count of its retries again.
    retry_reset_after: Duration,
    /// When the graph last tried each component again by itself.
    retry_times: BTreeMap<ComponentId, chrono::DateTime<chrono::Utc>>,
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
    peers: Arc<super::ControlPlane>,
    rejected_additions: Arc<std::sync::Mutex<Vec<Arc<addition::RejectedAddition>>>>,
    rejected_resources: Vec<Arc<addition::RejectedResources>>,
    pending_metadata: BTreeMap<(ComponentId, bool), controller::Command>,
    pending_exclusive_commands: std::collections::VecDeque<controller::Command>,
    deferred_activation: im::OrdSet<ComponentId>,
    metadata_changes: registry::MetadataChanges,
    protected_components: BTreeSet<ComponentId>,
    protected_resources: BTreeSet<ResourceId>,
    reported_resources: BTreeMap<ComponentId, BTreeSet<ResourceId>>,
    // Declaration origin is independent of the provider's cleanup ownership or name.
    observation_resources: BTreeSet<ResourceId>,
    management_protected: Arc<std::sync::atomic::AtomicBool>,
    allow_external_component_ids: bool,
    /// The test controls of continuous models, by component name.
    #[cfg(feature = "test-support")]
    test_controls: BTreeMap<ComponentName, crate::test_support::ContinuousModelTestControl>,
    /// Check point 2 at each build (5.5), installed by configuration
    /// management.
    creation_check: specification::CreationCheckSlot,
    retirement: Option<Arc<retirement::RetirementState>>,
    tasks: Arc<controller::ExecutionTasks>,
    edge_switches: std::sync::Mutex<edge_delivery::Switches>,
    port_views: std::sync::Mutex<BTreeMap<ComponentId, Arc<port_progress::PortView>>>,
}

impl Graph {
    pub(crate) fn set_component_identity_policy(&mut self, allow_external: bool) {
        self.allow_external_component_ids = allow_external;
    }

    /// Attaches test controls to the continuous models of these names.
    #[cfg(feature = "test-support")]
    pub(crate) fn set_test_controls(
        &mut self,
        controls: BTreeMap<ComponentName, crate::test_support::ContinuousModelTestControl>,
    ) {
        self.test_controls = controls;
    }

    /// The test clock of the continuous model named `name`, if it has one.
    #[cfg(feature = "test-support")]
    pub(super) fn test_clock(&self, name: &ComponentName) -> Option<super::TestClock> {
        self.test_controls
            .get(name)
            .map(|control| super::TestClock::new(control.clone()))
    }

    /// Shares the slot of the check each build of a component makes
    /// (check point 2, 5.5).
    pub(crate) fn set_creation_check(&mut self, slot: specification::CreationCheckSlot) {
        self.creation_check = slot;
    }

    pub(crate) fn into_component_batch(self) -> GraphResult<super::ComponentBatch> {
        assert_eq!(
            self.state(),
            GraphState::Ready,
            "component assembly must not be running"
        );
        let definition = self.snapshot.select(super::GraphSelection::All)?;
        let mut bindings = TopologyBindings {
            resources: self.resource_handles,
            resource_constructors: self.resource_constructors,
            factories: FactoryRegistry {
                factories: self.factories,
            },
            ..Default::default()
        };
        for slot in self.components {
            let component = slot.take_unstarted();
            if !matches!(
                component,
                NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
            ) {
                bindings.components.insert(
                    self.snapshot.external_bindings[component.descriptor().id()].clone(),
                    ConstructedComponent(component),
                );
            }
        }
        for (index, provider) in self.providers {
            if let DesiredPipe::External { binding, .. } = &self.edges[&index].pipe {
                bindings.pipes.insert(binding.clone(), Box::new(provider));
            }
        }
        Ok(super::ComponentBatch {
            definition,
            bindings,
        })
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
            feedback_shutdown: false,
            id: id.into(),
            telemetry: crate::observability::TelemetryOptions::default(),
            resolved_telemetry: None,
            logging: None,
            components: Vec::new(),
            edges: Vec::new(),
            streams: Vec::new(),
            requirements: PipeRequirements::default(),
            recovery_requirements: Vec::new(),
            cleanup_timeout: super::DEFAULT_CLEANUP_TIMEOUT,
            activation_timeout: super::DEFAULT_ACTIVATION_TIMEOUT,
            construction_timeout: super::DEFAULT_CONSTRUCTION_TIMEOUT,
            resource_construction_timeout: super::DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
            startup_timeout: super::DEFAULT_STARTUP_TIMEOUT,
            shutdown_timeout: super::DEFAULT_SHUTDOWN_TIMEOUT,
            retry_limit: super::DEFAULT_RETRY_LIMIT,
            retry_reset_after: super::DEFAULT_RETRY_RESET_AFTER,
            lifecycle_policies: BTreeMap::new(),
            relationship_policies: BTreeMap::new(),
            resources: BTreeMap::new(),
            resource_configurations: BTreeMap::new(),
            resource_dependencies: BTreeMap::new(),
            resource_handles: BTreeMap::new(),
            resource_constructors: BTreeMap::new(),
            input_merge: BTreeMap::new(),
            unbound_relationships: Vec::new(),
            readiness_required: BTreeSet::new(),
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

    /// Assess the actual constructed participants, including ordinary data
    /// subscriptions. This does not enable recovery or change processing.
    pub fn recovery_report(
        &self,
        requirement: &super::RecoveryRequirement,
    ) -> GraphResult<super::RecoveryPathReport> {
        self.recovery_report_in(&self.snapshot, requirement)
    }

    fn recovery_report_in(
        &self,
        snapshot: &GraphSnapshot,
        requirement: &super::RecoveryRequirement,
    ) -> GraphResult<super::RecoveryPathReport> {
        let participants =
            recovery::participants(&requirement.subscriber, snapshot.data_connections());
        let contracts = participants
            .iter()
            .filter_map(|id| self.ids.get(id).map(|index| (id, index)))
            .map(|(id, index)| {
                self.components[*index]
                    .recovery_contract()
                    .map(|contract| (id.clone(), contract))
            })
            .collect::<GraphResult<BTreeMap<_, _>>>()?;
        Ok(recovery::assess(
            snapshot,
            &self.resource_handles,
            &contracts,
            requirement,
        ))
    }

    fn validate_recovery(&self, allow_unconstructed: bool) -> GraphResult<()> {
        for component in self.ids.keys() {
            self.validate_input_progress(component)?;
        }
        for requirement in &self.snapshot.recovery_requirements {
            if requirement.guarantees.is_empty() || !self.ids.contains_key(&requirement.subscriber)
            {
                return Err(topology(
                    "recovery assertion requires a known subscriber and at least one guarantee",
                ));
            }
            let report = self.recovery_report(requirement)?;
            let mut pending = false;
            if allow_unconstructed {
                for id in &report.participants {
                    if let Some(index) = self.ids.get(id) {
                        pending |= !self.components[*index].is_constructed()?;
                    }
                }
            }
            if pending {
                continue;
            }
            report.validate()?;
        }
        Ok(())
    }

    fn validate_recovery_activation(
        &self,
        component: &ComponentId,
    ) -> GraphResult<Option<super::RecoveryRequirement>> {
        self.validate_input_progress(component)?;
        let mut selected = None;
        for requirement in &self.snapshot.recovery_requirements {
            if !recovery::participants(&requirement.subscriber, self.snapshot.data_connections())
                .contains(component)
            {
                continue;
            }
            self.recovery_report(requirement)?.validate()?;
            selected = Some(requirement.clone());
        }
        Ok(selected)
    }

    fn validate_input_progress(&self, component: &ComponentId) -> GraphResult<()> {
        let index = self.ids[component];
        let slot = &self.components[index];
        if slot.has_volatile_input_progress() {
            input_progress::validate(
                &slot.recovery_contract()?,
                &self.nodes[index],
                &self.snapshot.id,
            )
            .map_err(|source| {
                component_error(&self.nodes[index], "validate input progress", source)
            })?;
        }
        Ok(())
    }

    pub fn configuration_snapshot(&self) -> GraphResult<GraphConfigurationSnapshot> {
        self.registry.borrow().configuration_snapshot()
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
    /// objects for another run with fresh pipes. Call `dispose()` after the last run.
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
        self.peers = if self.observability.telemetry.policy().metrics_enabled() {
            let telemetry = self.observability.telemetry.clone();
            let observed = self.observed.subscribe();
            super::ControlPlane::with_readiness_observer(
                64,
                Some(Arc::new(move |plane| {
                    telemetry.publish_components(&observed.borrow(), Some(plane));
                })),
            )?
        } else {
            super::ControlPlane::new(64)?
        };
        let (cancel, cancellation) = watch::channel(false);
        let (commands, receiver) = controller::command_channel();
        let control = GraphControl {
            telemetry: self.observability.telemetry.clone(),
            startup_timeout: self.startup_timeout,
            shutdown_timeout: self.shutdown_timeout,
            cancel,
            state: self.state.subscribe(),
            commands,
            observed: self.observed.subscribe(),
            desired: self.desired.subscribe(),
            inspector: self.inspector.clone(),
            peers: self.peers.clone(),
            registry: self.registry.subscribe(),
            rejected_additions: self.rejected_additions.clone(),
            retry_requests: self.retry_requests.clone(),
            management_protected: self.management_protected.clone(),
            management_access: false,
            allow_external_component_ids: self.allow_external_component_ids,
            dependency_refresh: None,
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
        self.shutdown_until(&deadline).await?;
        // The graph's components no longer exist once it is disposed.
        self.observability
            .telemetry
            .sync_component_names(std::iter::empty());
        self.state.send_replace(GraphState::CleanupRequired);
        let rejected = self
            .rejected_additions
            .lock_checked("rejected addition cleanup registry")?
            .clone();
        let mut errors = Vec::new();
        for addition in rejected {
            let result = deadline
                .wait(
                    "releasing rejected additions",
                    true,
                    addition.dispose(&self.resource_handles, self.cleanup_timeout),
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
        self.rejected_additions
            .lock_checked("rejected addition cleanup registry")?
            .retain(|addition| !addition.complete());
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
        let deadline = super::OperationDeadline::new(
            self.snapshot.id.clone(),
            "run cleanup",
            self.shutdown_timeout,
        )?;
        let mut errors = match deadline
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
        if let Err(error) = self.peers.close() {
            errors.push(GraphError::Control(error));
        }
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

#[cfg(test)]
mod work_budget_tests {
    use super::NodeWorkBudget;
    use std::{
        future::Future,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        task::{Context, Wake, Waker},
    };

    #[derive(Default)]
    struct NodeWake(AtomicUsize);

    impl Wake for NodeWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn unexhausted_work_does_not_construct_a_yield_future() {
        let budget = NodeWorkBudget::default();
        for _ in 0..63 {
            assert!(budget.checkpoint().is_none());
        }
        assert!(budget.checkpoint().is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn exhausted_work_requeues_the_node_without_a_runtime_turn() {
        let budget = NodeWorkBudget::default();
        let work = budget.run(async {
            for _ in 0..64 {
                if let Some(yield_node) = budget.checkpoint() {
                    yield_node.await;
                }
            }
        });
        tokio::pin!(work);
        let wake = Arc::new(NodeWake::default());
        let waker = Waker::from(wake.clone());
        let mut context = Context::from_waker(&waker);
        assert!(work.as_mut().poll(&mut context).is_pending());
        assert_eq!(wake.0.load(Ordering::Relaxed), 1);
        assert!(work.as_mut().poll(&mut context).is_ready());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ready_work_still_yields_at_the_per_poll_limit() {
        let budget = NodeWorkBudget::default();
        let work = budget.run(async {
            for _ in 0..128 {
                if let Some(yield_node) = budget.checkpoint() {
                    yield_node.await;
                }
            }
        });
        tokio::pin!(work);
        assert!(futures::poll!(&mut work).is_pending());
        assert!(futures::poll!(&mut work).is_pending());
        assert!(futures::poll!(&mut work).is_ready());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn suspended_work_does_not_accumulate_artificial_yields() {
        let budget = NodeWorkBudget::default();
        let work = budget.run(async {
            for _ in 0..128 {
                tokio::task::yield_now().await;
                if let Some(yield_node) = budget.checkpoint() {
                    yield_node.await;
                }
            }
        });
        tokio::pin!(work);
        for _ in 0..128 {
            assert!(futures::poll!(&mut work).is_pending());
        }
        assert!(futures::poll!(&mut work).is_ready());
    }
}

#[cfg(test)]
mod merge_tests {
    use super::event_time_selection;

    #[test]
    fn untimed_heads_keep_their_arrival_position() {
        let early = chrono::DateTime::from_timestamp(10, 0);
        let late = chrono::DateTime::from_timestamp(50, 0);
        assert_eq!(event_time_selection([late, None, early].into_iter()), 0);
        assert_eq!(event_time_selection([None, early, late].into_iter()), 0);
        assert_eq!(event_time_selection([late, early, None].into_iter()), 1);
    }
}
