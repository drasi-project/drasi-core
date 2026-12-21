// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::*;
use crate::graph::{
    ComponentConstruction, ComponentFactory, ComponentLifecycle, ConstructedComponent,
    ControlHandler, DesiredComponent, FailurePhase, ObservedComponent, OperationEpoch,
    RealizationState, ResourceRealization, ResourceSpecification, TopologyBindings,
};
use drasi_contracts::sync::MutexExt;
use tokio::sync::oneshot;

/// Ownership returned with a rejected addition. The graph also retains this
/// owner until disposal, so discarding an error cannot lose asynchronous cleanup.
pub struct RejectedAddition {
    value: tokio::sync::Mutex<Option<ComponentAddition>>,
    complete: std::sync::atomic::AtomicBool,
    cleanup_started: std::sync::atomic::AtomicBool,
    cleanup: super::resource_tasks::ResourceTasks,
}

impl std::fmt::Debug for RejectedAddition {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RejectedAddition")
            .field(
                "complete",
                &self.complete.load(std::sync::atomic::Ordering::Acquire),
            )
            .finish_non_exhaustive()
    }
}

impl RejectedAddition {
    pub(super) fn new(addition: ComponentAddition) -> Arc<Self> {
        Arc::new(Self {
            value: tokio::sync::Mutex::new(Some(addition)),
            complete: std::sync::atomic::AtomicBool::new(false),
            cleanup_started: std::sync::atomic::AtomicBool::new(false),
            cleanup: super::resource_tasks::ResourceTasks::default(),
        })
    }

    /// Recover the supplied instances/resources instead of letting graph
    /// disposal reclaim them. Only one caller can take the rejected value, and
    /// it cannot be reclaimed after cleanup has begun.
    pub async fn take(&self) -> Option<ComponentAddition> {
        let mut value = self.value.lock().await;
        if self
            .cleanup_started
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let result = value.take();
        self.complete
            .store(true, std::sync::atomic::Ordering::Release);
        result
    }

    pub(super) fn complete(&self) -> bool {
        self.complete.load(std::sync::atomic::Ordering::Acquire)
    }

    // INVARIANT: owned rejected addition
    #[allow(clippy::expect_used)]
    pub(super) async fn dispose(
        &self,
        existing: &BTreeMap<ResourceId, ResourceHandle>,
        timeout: Duration,
    ) -> GraphResult<()> {
        let mut value = self.value.lock().await;
        let Some(addition) = value.as_mut() else {
            return Ok(());
        };
        self.cleanup_started
            .store(true, std::sync::atomic::Ordering::Release);
        cleanup_rejected_resources(
            &addition.resources,
            &mut addition.bindings.resources,
            &self.cleanup,
            existing,
            timeout,
        )
        .await?;
        let addition = value.take().expect("owned rejected addition");
        let component = addition.definition.descriptor.id().clone();
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(addition)));
        self.complete
            .store(true, std::sync::atomic::Ordering::Release);
        dropped.map_err(|payload| GraphError::Component {
            component,
            operation: "dispose rejected addition",
            source: crate::graph::ComponentPanic::new(anyhow::anyhow!(
                "rejected extension destruction: {}",
                crate::graph::bounded_panic_message(payload)
            ))
            .into(),
        })
    }
}

pub(crate) struct RejectedResources {
    specifications: Vec<ResourceSpecification>,
    handles: tokio::sync::Mutex<BTreeMap<ResourceId, ResourceHandle>>,
    cleanup: super::resource_tasks::ResourceTasks,
    complete: std::sync::atomic::AtomicBool,
}

impl RejectedResources {
    pub(crate) fn new(
        specifications: impl IntoIterator<Item = ResourceSpecification>,
        handles: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Option<Arc<Self>> {
        let specifications: Vec<_> = specifications
            .into_iter()
            .filter(|resource| {
                resource.ownership == ResourceOwnership::Graph && handles.contains_key(&resource.id)
            })
            .collect();
        if specifications.is_empty() {
            return None;
        }
        let handles = specifications
            .iter()
            .map(|resource| (resource.id.clone(), handles[&resource.id].clone()))
            .collect();
        Some(Arc::new(Self {
            specifications,
            handles: tokio::sync::Mutex::new(handles),
            cleanup: super::resource_tasks::ResourceTasks::default(),
            complete: std::sync::atomic::AtomicBool::new(false),
        }))
    }

    pub(crate) fn complete(&self) -> bool {
        self.complete.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) async fn adopted(&self, existing: &BTreeMap<ResourceId, ResourceHandle>) {
        let mut handles = self.handles.lock().await;
        handles.retain(|_, handle| {
            !existing
                .values()
                .any(|current| current.same_instance(handle))
        });
        self.complete
            .store(handles.is_empty(), std::sync::atomic::Ordering::Release);
    }

    pub(crate) async fn dispose(
        &self,
        existing: &BTreeMap<ResourceId, ResourceHandle>,
        timeout: Duration,
    ) -> GraphResult<()> {
        let mut handles = self.handles.lock().await;
        cleanup_rejected_resources(
            &self.specifications,
            &mut handles,
            &self.cleanup,
            existing,
            timeout,
        )
        .await?;
        self.complete
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }
}

impl Drop for RejectedResources {
    fn drop(&mut self) {
        if !self.handles.get_mut().is_empty() || !self.cleanup.is_empty() {
            log::warn!("Unaccepted resource bindings dropped before retained cleanup completed");
        }
    }
}

async fn cleanup_rejected_resources(
    specifications: &[ResourceSpecification],
    handles: &mut BTreeMap<ResourceId, ResourceHandle>,
    cleanup: &super::resource_tasks::ResourceTasks,
    existing: &BTreeMap<ResourceId, ResourceHandle>,
    timeout: Duration,
) -> GraphResult<()> {
    let owned: Vec<_> = specifications
        .iter()
        .filter(|resource| resource.ownership == ResourceOwnership::Graph)
        .map(|resource| resource.id.clone())
        .collect();
    let mut errors = Vec::new();
    for id in owned {
        let handle = handles.remove(&id);
        if handle.is_none() && !cleanup.contains(&id) {
            continue;
        }
        let release_only = handle.as_ref().is_some_and(|handle| {
            existing.values().any(|current| {
                current.same_instance(handle) || super::resources::same_provider(current, handle)
            })
        });
        let job = cleanup.shutdown_rejected(&id, handle, timeout, release_only)?;
        let joined = tokio::time::timeout(timeout, job.wait()).await;
        let result = match joined {
            Ok(_) => {
                let (handle, result) = cleanup.complete_rejected(&job);
                if let Some(handle) = handle {
                    handles.insert(id.clone(), handle);
                }
                result
            }
            Err(error) => Err(GraphError::ResourceCleanup {
                resource: id.clone(),
                source: error.into(),
            }),
        };
        match result {
            Ok(()) => {}
            Err(error) => {
                errors.push(error);
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(GraphError::Cleanup {
            primary: None,
            errors,
        })
    }
}

impl Drop for RejectedAddition {
    fn drop(&mut self) {
        if !self.cleanup.is_empty()
            || self.value.get_mut().as_ref().is_some_and(|addition| {
                addition.resources.iter().any(|resource| {
                    resource.ownership == ResourceOwnership::Graph
                        && addition.bindings.resources.contains_key(&resource.id)
                })
            })
        {
            log::warn!("Rejected addition dropped without returning its resources or awaiting graph disposal");
        }
    }
}

/// A declaration and its optional construction bindings. Accepting this value adds
/// the node; validation, construction and activation are observable node outcomes.
pub struct ComponentAddition {
    pub definition: DesiredComponent,
    pub resources: Vec<ResourceSpecification>,
    pub bindings: TopologyBindings,
}

impl ComponentAddition {
    pub fn new(name: ComponentName, instance: ConstructedComponent) -> Self {
        let descriptor = instance.0.descriptor().clone();
        let binding = super::BindingToken::generate();
        let definition = DesiredComponent {
            name,
            descriptor,
            role: instance.0.role(),
            completion: instance.0.completion(),
            streams: BTreeMap::new(),
            lifecycle: LifecyclePolicy::default(),
            input_merge: InputMergePolicy::default(),
            construction: ComponentConstruction::External {
                binding: binding.clone(),
            },
        };
        let mut bindings = TopologyBindings::default();
        bindings.components.insert(binding, instance);
        Self {
            definition,
            resources: Vec::new(),
            bindings,
        }
    }

    // INVARIANT: a new registry has no duplicate factory
    #[allow(clippy::expect_used)]
    pub fn from_specification(
        name: ComponentName,
        specification: ComponentSpecification,
        factory: Arc<dyn ComponentFactory>,
    ) -> Self {
        let mut addition = Self::declaration(name, specification);
        addition
            .bindings
            .factories
            .register(factory)
            .expect("a new registry has no duplicate factory");
        addition
    }

    /// Declare a factory-built component without requiring its implementation
    /// to be registered yet. The graph retains missing factories as dependency
    /// waits; register one later through [`GraphControl::register_factory`] or
    /// [`crate::DrasiLib::register_component_factory`].
    pub fn declaration(name: ComponentName, specification: ComponentSpecification) -> Self {
        let definition = DesiredComponent {
            name,
            descriptor: specification.descriptor.clone(),
            role: specification.role,
            completion: specification.completion,
            streams: BTreeMap::new(),
            lifecycle: LifecyclePolicy::default(),
            input_merge: InputMergePolicy::default(),
            construction: ComponentConstruction::Factory(specification),
        };
        Self {
            definition,
            resources: Vec::new(),
            bindings: TopologyBindings::default(),
        }
    }

    pub fn auto_start(mut self, enabled: bool) -> Self {
        self.definition.lifecycle.auto_start = enabled;
        self
    }

    pub fn bind_stream(mut self, port: PortId, stream: StreamId) -> Self {
        self.definition.streams.insert(port, stream);
        self
    }

    pub fn require_downstream_ready(mut self) -> Self {
        self.bindings
            .readiness_required
            .insert(self.definition.descriptor.id().clone());
        self
    }

    /// Retain auto-start policy but let the containing instance start it later.
    pub fn defer_activation(mut self) -> Self {
        self.bindings.defer_activation = true;
        self
    }

    pub fn with_resource(
        mut self,
        specification: ResourceSpecification,
        handle: ResourceHandle,
    ) -> Self {
        self.bindings
            .resources
            .insert(specification.id.clone(), handle);
        self.resources.push(specification);
        self
    }
}

/// A handle to one addition, never to a later component reusing the same ID.
///
/// `wait_started().await` waits for successful readiness in this construction
/// generation's most recently requested activation. Completion is retained after
/// stop until another start is requested. Use `tokio::time::timeout` for a deadline.
#[derive(Clone)]
pub struct ComponentHandle {
    control: GraphControl,
    id: ComponentId,
    generation: ComponentGeneration,
    lifecycle_members: Option<Arc<BTreeMap<ComponentId, ComponentGeneration>>>,
}

impl ComponentHandle {
    pub(crate) fn with_control(mut self, control: GraphControl) -> Self {
        self.control = control;
        self
    }

    pub(crate) fn with_lifecycle_members(
        mut self,
        members: BTreeMap<ComponentId, ComponentGeneration>,
    ) -> GraphResult<Self> {
        if members.get(&self.id) != Some(&self.generation) {
            return Err(GraphError::StaleGeneration);
        }
        self.lifecycle_members = Some(Arc::new(members));
        Ok(self)
    }

    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    pub fn generation(&self) -> ComponentGeneration {
        self.generation
    }

    /// Rename this generation without invoking plugin or lifecycle callbacks.
    pub async fn rename(&self, name: ComponentName) -> GraphResult<()> {
        self.observed()?;
        if let Some(editor) = &self.control.name_editor {
            return editor(self.id.clone(), self.generation, name).await;
        }
        self.control.require_configuration_write()?;
        let (reply, result) = oneshot::channel();
        self.control
            .commands
            .send(controller::Command::Rename {
                component: self.id.clone(),
                generation: self.generation,
                name,
                management_access: self.control.management_access,
                reply,
            })
            .await
            .map_err(|_| GraphError::ControllerClosed)?;
        result.await.map_err(|_| GraphError::ControllerClosed)??;
        self.control.refresh_dependencies().await
    }

    /// Set readiness-gated activation before starting this component.
    pub async fn require_downstream_ready(&self, required: bool) -> GraphResult<()> {
        self.control
            .observe_control("readiness_policy")?
            .run_control(async {
                self.control.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.control
                    .commands
                    .send(controller::Command::ReadinessPolicy {
                        component: self.id.clone(),
                        generation: self.generation,
                        required,
                        management_access: self.control.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    /// Configure a data output's stream. An unbound output can acquire its
    /// first stream after activation; changing a running stream requires reconciliation.
    pub async fn bind_stream(&self, port: PortId, stream: StreamId) -> GraphResult<()> {
        self.control
            .observe_control("bind_stream")?
            .run_control(async {
                self.control.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.control
                    .commands
                    .send(controller::Command::BindStream {
                        component: self.id.clone(),
                        generation: self.generation,
                        port,
                        stream,
                        management_access: self.control.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    pub fn observed(&self) -> GraphResult<ObservedComponent> {
        self.control
            .observed()
            .components
            .get(&self.id)
            .filter(|node| node.generation == self.generation)
            .cloned()
            .ok_or(GraphError::StaleGeneration)
    }

    pub fn control(&self) -> GraphResult<super::super::ComponentControl> {
        self.observed()?;
        self.control
            .peers
            .sender(&self.id, self.generation)
            .map_err(GraphError::from)
    }

    pub async fn set_control_handler(&self, handler: Arc<dyn ControlHandler>) -> GraphResult<()> {
        self.control
            .observe_control("set_control_handler")?
            .run_control(async {
                self.control.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.control
                    .commands
                    .send(controller::Command::ControlHandler {
                        component: self.id.clone(),
                        generation: self.generation,
                        handler,
                        management_access: self.control.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    /// Observe readiness without issuing a lifecycle operation. Missing
    /// prerequisites can keep this pending; callers may bound their own wait.
    pub async fn wait_created(&self) -> GraphResult<()> {
        self.wait(false).await
    }

    /// Observe readiness without a deadline; `start()` bounds its entire
    /// operation, including this observation, with the owning graph's budget.
    pub async fn wait_started(&self) -> GraphResult<()> {
        self.wait(true).await
    }

    async fn wait(&self, started: bool) -> GraphResult<()> {
        let mut changes = self.control.subscribe_registry();
        loop {
            self.observed()?;
            let snapshot = changes.borrow_and_update().clone();
            if let Some(node) = snapshot
                .observed
                .components
                .get(&self.id)
                .filter(|node| node.generation == self.generation)
            {
                if started && node.started
                    || !started && node.realization == RealizationState::Created
                {
                    return Ok(());
                }
                if let Some(failure) = &node.failure {
                    return Err(GraphError::Reported {
                        cause: failure.cause.clone(),
                    });
                }
            }
            tokio::select! {
                biased;
                changed = changes.changed() => changed.map_err(|_| GraphError::ControllerClosed)?,
                _ = self.control.commands.closed() => return Err(GraphError::ControllerClosed),
            }
        }
    }

    fn lifecycle_deadline(
        &self,
        operation: &'static str,
        timeout: std::time::Duration,
    ) -> GraphResult<super::super::OperationDeadline> {
        super::super::OperationDeadline::new(
            format!("{}/{}", self.control.desired_snapshot().id, self.id),
            operation,
            timeout,
        )
    }

    async fn start_requested_until(
        &self,
        deadline: &super::super::OperationDeadline,
    ) -> GraphResult<super::super::StartReport> {
        deadline
            .wait("waiting for component creation", false, self.wait_created())
            .await??;
        if let Some(members) = &self.lifecycle_members {
            let report = deadline
                .wait(
                    "starting component group",
                    true,
                    self.control.start_members(members.as_ref().clone()),
                )
                .await??;
            self.observed()?;
            return Ok(report);
        }
        let report = self
            .control
            .lifecycle_request_until(deadline, |reply| controller::Command::HandleStart {
                component: self.id.clone(),
                generation: self.generation,
                reply,
            })
            .await?;
        self.observed()?;
        Ok(report)
    }

    pub async fn start(&self) -> GraphResult<()> {
        let deadline = self.lifecycle_deadline("start", self.control.startup_timeout)?;
        self.refuse_after_failed_creation("start")?;
        let report = match self.start_requested_until(&deadline).await {
            Err(GraphError::OperationInProgress)
                if matches!(
                    self.observed()?.lifecycle,
                    ComponentLifecycle::Starting | ComponentLifecycle::Running
                ) =>
            {
                return deadline
                    .wait("waiting for component readiness", true, self.wait_started())
                    .await?;
            }
            report => report?,
        };
        match report.components.get(&self.id) {
            Some(
                super::super::StartOutcome::Started | super::super::StartOutcome::AlreadyRunning,
            ) => {
                deadline
                    .wait("waiting for component readiness", true, self.wait_started())
                    .await?
            }
            Some(super::super::StartOutcome::StartFailed(failure)) => Err(GraphError::Reported {
                cause: failure.cause.clone(),
            }),
            Some(super::super::StartOutcome::Blocked { .. })
                if self
                    .control
                    .desired_snapshot()
                    .readiness_required
                    .contains(&self.id) =>
            {
                deadline
                    .wait("waiting for component readiness", true, self.wait_started())
                    .await?
            }
            _ => Err(GraphError::StartupIncomplete),
        }
    }

    /// Refuses a start or a stop request after a failed creation, where
    /// neither is valid (`spec/component_state.qnt`): nothing is done, the
    /// failure stays on record, and the request there is a retry. The
    /// controller makes the same check when it takes a request for one
    /// component; this one also covers a request for a component group.
    fn refuse_after_failed_creation(&self, request: &'static str) -> GraphResult<()> {
        let state = self.observed()?.state();
        if state == super::super::LifecycleState::CreationFailed {
            return Err(GraphError::RequestRefused {
                component: self.id.clone(),
                request,
                state,
            });
        }
        Ok(())
    }

    pub async fn stop(&self) -> GraphResult<()> {
        let deadline = self.lifecycle_deadline("stop", self.control.shutdown_timeout)?;
        self.refuse_after_failed_creation("stop")?;
        if let Some(members) = &self.lifecycle_members {
            self.observed()?;
            let report = deadline
                .wait(
                    "stopping component group",
                    true,
                    self.control.stop_members(members.as_ref().clone()),
                )
                .await??;
            if report.summary != super::super::OperationSummary::Completed {
                return Err(GraphError::Component {
                    component: self.id.clone(),
                    operation: "stop component group",
                    source: super::super::LifecycleReportError::Stop(report).into(),
                });
            }
            self.observed()?;
            return Ok(());
        }
        let report = self
            .control
            .lifecycle_request_until(&deadline, |reply| controller::Command::HandleStop {
                component: self.id.clone(),
                generation: self.generation,
                reply,
            })
            .await?;
        self.observed()?;
        match report.components.get(&self.id) {
            Some(super::super::StopOutcome::StopFailed(failure)) => Err(GraphError::Reported {
                cause: failure.cause.clone(),
            }),
            Some(_) => Ok(()),
            None => Err(GraphError::StaleGeneration),
        }
    }
}

impl std::fmt::Debug for ComponentHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ComponentHandle")
            .field("id", &self.id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl GraphControl {
    /// Declare a connection. Reconstructible pipes can retain missing endpoints
    /// as boundary declarations; required connections bind when they appear.
    /// Optional/orphan boundaries need an explicit bind to become active.
    /// Opaque external pipes require both endpoints to be declared.
    /// Pipe creation failures remain in the returned reconciliation report.
    pub async fn connect(
        &self,
        edge: EdgeDefinition,
        provider: Box<dyn PipeProvider>,
        policy: RelationshipPolicy,
    ) -> GraphResult<super::ReconciliationReport> {
        let desired = self.desired_snapshot();
        if desired
            .edges
            .iter()
            .any(|existing| existing.definition == edge)
            || desired
                .unbound_relationships
                .iter()
                .any(|existing| existing.definition == edge)
        {
            return Err(topology("duplicate connection"));
        }
        let capabilities = provider.capabilities().map_err(|source| GraphError::Pipe {
            edge: desired.edges.len(),
            source,
        })?;
        let binding = super::BindingToken::generate();
        let pipe = provider
            .specification()
            .unwrap_or_else(|| super::DesiredPipe::External {
                binding: binding.clone(),
                capabilities: capabilities.supported().iter().copied().collect(),
                capacity: capabilities.capacity().map(std::num::NonZeroUsize::get),
                resources: provider.resource_dependencies(),
                exclusive_resources: provider.exclusive_resources(),
            });
        if pipe.resource_dependencies() != provider.resource_dependencies() {
            return Err(topology(
                "pipe recipe omits its declared resource dependencies",
            ));
        }
        let external = match &pipe {
            super::DesiredPipe::External { binding, .. } => Some(binding.clone()),
            _ => None,
        };
        let preview = self
            .preview(
                desired.revision,
                vec![super::DesiredMutation::Bind(super::DesiredRelationship {
                    definition: edge,
                    pipe,
                    policy,
                })],
            )
            .await?;
        let mut bindings = TopologyBindings::default();
        if let Some(binding) = external {
            bindings.pipes.insert(binding, provider);
        }
        self.reconcile(preview, bindings).await
    }

    /// Add a node and return without waiting for its realization or activation.
    /// Only rejection of the graph addition is a method error. Later failures
    /// belong to the returned generation-specific handle.
    pub async fn add_component(&self, addition: ComponentAddition) -> GraphResult<ComponentHandle> {
        self.add_component_with_authority(addition, false).await
    }

    // INVARIANT: only an addition was sent
    #[allow(clippy::unreachable)]
    async fn add_component_with_authority(
        &self,
        addition: ComponentAddition,
        created: bool,
    ) -> GraphResult<ComponentHandle> {
        self.observe_control("add_component")?
            .run_control(async {
                if let Err(cause) = self.require_configuration_write() {
                    let addition = RejectedAddition::new(addition);
                    self.rejected_additions
                        .lock_checked("rejected addition ownership")?
                        .push(addition.clone());
                    return Err(GraphError::AdditionRejected {
                        cause: Box::new(cause),
                        addition,
                    });
                }
                let (reply, result) = oneshot::channel();
                if let Err(error) = self
                    .commands
                    .send(controller::Command::Add {
                        addition,
                        created,
                        management_access: self.management_access,
                        reply,
                    })
                    .await
                {
                    let controller::Command::Add { addition, .. } = error.0 else {
                        unreachable!("only an addition was sent");
                    };
                    let rejected = RejectedAddition::new(addition);
                    let mut pending = self.rejected_additions.lock_recover();
                    pending.retain(|addition| !addition.complete());
                    pending.push(rejected.clone());
                    return Err(GraphError::AdditionRejected {
                        cause: Box::new(GraphError::ControllerClosed),
                        addition: rejected,
                    });
                }
                let (id, generation) = result.await.map_err(|_| GraphError::ControllerClosed)??;
                self.refresh_dependencies().await?;
                Ok(ComponentHandle {
                    control: self.clone(),
                    id,
                    generation,
                    lifecycle_members: None,
                })
            })
            .await
    }

    pub fn component_handle_by_id(&self, id: &ComponentId) -> GraphResult<ComponentHandle> {
        let generation = self
            .observed()
            .components
            .get(id)
            .ok_or_else(|| topology(format!("unknown component {id}")))?
            .generation;
        Ok(ComponentHandle {
            control: self.clone(),
            id: id.clone(),
            generation,
            lifecycle_members: None,
        })
    }

    /// Resolve a current name to a generation-fenced component handle.
    /// Later renames or reuse of the old name cannot retarget this handle.
    pub fn component_handle_by_name(&self, name: &ComponentName) -> GraphResult<ComponentHandle> {
        let publication = self.registry_snapshot();
        let node = publication
            .desired
            .component_by_name(name)
            .ok_or_else(|| topology(format!("unknown component name {name}")))?;
        let id = node.descriptor.id();
        let generation = publication
            .observed
            .components
            .get(id)
            .ok_or(GraphError::StaleGeneration)?
            .generation;
        Ok(ComponentHandle {
            control: self.clone(),
            id: id.clone(),
            generation,
            lifecycle_members: None,
        })
    }

    /// Change only graph-owned name metadata, addressed by immutable UUID.
    pub async fn rename_component(&self, id: &ComponentId, name: ComponentName) -> GraphResult<()> {
        self.component_handle_by_id(id)?.rename(name).await
    }

    /// Host wiring for control-only component connections.
    /// Component code receives only a restricted `ComponentControl`, never this
    /// authority to change the connection graph.
    pub async fn set_control_connections(
        &self,
        connections: Vec<(ComponentId, ComponentId)>,
    ) -> GraphResult<()> {
        self.observe_control("set_control_connections")?
            .run_control(async {
                self.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(controller::Command::ControlConnections {
                        connections,
                        subscriptions: false,
                        subscriber: None,
                        management_access: self.management_access,
                        reply,
                    })
                    .await
                    .map_err(|_| GraphError::ControllerClosed)?;
                result.await.map_err(|_| GraphError::ControllerClosed)?
            })
            .await
    }

    /// Data subscription topology implemented by ordinary component hosts.
    pub async fn set_subscriptions(
        &self,
        connections: Vec<(ComponentId, ComponentId)>,
    ) -> GraphResult<()> {
        self.observe_control("set_subscriptions")?
            .run_control(async {
                self.require_configuration_write()?;
                let (reply, result) = oneshot::channel();
                self.commands
                    .send(controller::Command::ControlConnections {
                        connections,
                        subscriptions: true,
                        subscriber: None,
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

pub(super) fn insert(
    graph: &mut Graph,
    pending: &mut Option<ComponentAddition>,
) -> GraphResult<(usize, ComponentId, ComponentGeneration)> {
    // INVARIANT: unprocessed addition; validated addition; observed component; declared borrowed
    // resource
    #[allow(clippy::expect_used)]
    let addition = pending.as_ref().expect("unprocessed addition");
    let id = addition.definition.descriptor.id().clone();
    graph.check_component_identity(&id, &addition.definition.name)?;
    let revision = GraphRevision(
        graph
            .snapshot
            .revision
            .0
            .checked_add(1)
            .ok_or_else(|| GraphError::internal("graph revision exhausted"))?,
    );
    let next_generation = graph
        .next_generation
        .checked_add(1)
        .ok_or_else(|| GraphError::internal("component generation exhausted"))?;
    let mut resource_ids = BTreeSet::new();
    for resource in &addition.resources {
        validate_identifier("resource binding", &resource.binding)?;
        if !resource_ids.insert(resource.id.clone())
            || graph.snapshot.resources.contains_key(&resource.id)
        {
            return Err(topology(format!("duplicate resource {}", resource.id)));
        }
        if addition
            .bindings
            .resources
            .get(&resource.id)
            .is_some_and(|handle| handle.purpose() != resource.purpose)
        {
            return Err(topology(format!(
                "resource {} has an incompatible role",
                resource.id
            )));
        }
        for (dependent, required) in &graph.snapshot.resource_dependencies {
            if let Some(role) = required.get(&resource.id) {
                if *role != resource.purpose {
                    return Err(topology(format!(
                        "resource {dependent} requires a different role for {}",
                        resource.id
                    )));
                }
                if graph.snapshot.resources[dependent].ownership == ResourceOwnership::Borrowed
                    && resource.ownership == ResourceOwnership::Graph
                {
                    return Err(topology(
                        "a borrowed resource cannot retain a graph-owned dependency",
                    ));
                }
            }
        }
    }
    let next_resource_generation = graph
        .next_resource_generation
        .checked_add(resource_ids.len() as u64)
        .ok_or_else(|| GraphError::internal("resource generation exhausted"))?;
    let resource_generations: BTreeMap<_, _> = resource_ids
        .iter()
        .enumerate()
        .map(|(offset, id)| (id.clone(), graph.next_resource_generation + offset as u64))
        .collect();
    let mut newly_bound = BTreeSet::new();
    for (id, handle) in &addition.bindings.resources {
        if resource_ids.contains(id) {
            continue;
        }
        let declaration = graph
            .snapshot
            .resources
            .get(id)
            .ok_or_else(|| topology("an addition cannot bind an undeclared resource"))?;
        if declaration.ownership != ResourceOwnership::Borrowed
            || declaration.purpose != handle.purpose()
            || handle.has_cleanup()
            || graph.resource_handles.contains_key(id)
            || graph.pending_resource_cleanup.contains_key(id)
            || graph.tasks.resources.contains(id)
            || graph.resource_constructors.contains_key(id)
        {
            return Err(topology(
                "an addition can only supply a previously unbound borrowed resource",
            ));
        }
        newly_bound.insert(id.clone());
    }
    if !addition.bindings.pipes.is_empty() {
        return Err(topology("add pipes using a connection mutation"));
    }
    if !addition.bindings.resource_constructors.is_empty() {
        return Err(topology("deferred resources require graph reconciliation"));
    }
    if addition
        .bindings
        .subscriptions
        .iter()
        .any(|(from, to)| to != &id || from == to)
    {
        return Err(topology(
            "an addition can declare only its own non-self input subscriptions",
        ));
    }
    let expected = match &addition.definition.construction {
        ComponentConstruction::External { binding } => Some(binding),
        ComponentConstruction::Factory(_) => None,
    };
    if addition
        .bindings
        .components
        .keys()
        .any(|binding| Some(binding) != expected)
    {
        return Err(topology(
            "an addition contains unrelated component instances",
        ));
    }
    if addition
        .bindings
        .readiness_required
        .iter()
        .any(|target| target != &id)
    {
        return Err(topology(
            "an addition cannot change another component's readiness policy",
        ));
    }
    for (identity, factory) in &addition.bindings.factories.factories {
        if graph
            .factories
            .get(identity)
            .is_some_and(|prior| !Arc::ptr_eq(prior, factory))
        {
            return Err(topology(
                "an implementation identity cannot change its factory",
            ));
        }
    }
    let mut candidate = graph.snapshot.select(super::super::GraphSelection::All)?;
    candidate.components.push(addition.definition.clone());
    candidate
        .resources
        .extend(addition.resources.iter().cloned());
    candidate
        .subscriptions
        .extend(addition.bindings.subscriptions.iter().cloned());
    candidate.validate_structure()?;
    let mut future_ids = graph.ids.clone();
    future_ids.insert(id.clone(), graph.components.len());
    let order =
        super::dependency_order(&future_ids, &graph.snapshot.edges, &candidate.subscriptions)?;
    if let ComponentConstruction::External { binding } = &addition.definition.construction {
        if let Some(component) = addition.bindings.components.get(binding) {
            component
                .0
                .output_readers()
                .validate(&addition.definition.descriptor)
                .map_err(|error| GraphError::topology_cause("invalid output readers", error))?;
        }
    }
    // INVARIANT: unprocessed addition; validated addition; observed component; declared borrowed
    // resource
    #[allow(clippy::expect_used)]
    let mut addition = pending.take().expect("validated addition");
    graph
        .factories
        .extend(addition.bindings.factories.factories);
    graph
        .snapshot
        .readiness_required
        .extend(addition.bindings.readiness_required);
    let component = match &addition.definition.construction {
        ComponentConstruction::Factory(specification) => graph
            .factories
            .get(&specification.implementation)
            .cloned()
            .map(|factory| NodeObject::Deferred {
                specification: Arc::new(specification.clone()),
                factory,
            }),
        ComponentConstruction::External { binding } => addition
            .bindings
            .components
            .remove(binding)
            .map(|component| component.0),
    }
    .unwrap_or_else(|| NodeObject::Unresolved(Arc::new(addition.definition.clone())));
    let node = NodeSnapshot {
        name: addition.definition.name.clone(),
        descriptor: addition.definition.descriptor.clone(),
        role: addition.definition.role,
        completion: addition.definition.completion,
        output_streams: addition.definition.streams.clone(),
        input_merge: addition.definition.input_merge,
    };
    let index = graph.components.len();
    let generation = ComponentGeneration(graph.next_generation);
    graph.next_generation = next_generation;
    graph.ids.insert(id.clone(), index);
    graph.nodes.push(node.clone());
    graph.components.push(controller::InstanceSlot::declared(
        id.clone(),
        component,
        generation,
        graph.metadata_changes.clone(),
    ));
    graph.order = order;
    let mut nodes = graph.snapshot.nodes.to_vec();
    nodes.push(node);
    graph.snapshot.nodes = nodes.into();
    graph.snapshot.revision = revision;
    let mut subscriptions: BTreeSet<_> = graph.snapshot.subscriptions.iter().cloned().collect();
    subscriptions.extend(addition.bindings.subscriptions);
    graph.snapshot.subscriptions = subscriptions.into_iter().collect::<Vec<_>>().into();
    graph
        .snapshot
        .lifecycle_policies
        .insert(id.clone(), addition.definition.lifecycle);
    match addition.definition.construction {
        ComponentConstruction::Factory(specification) => {
            graph
                .snapshot
                .specifications
                .insert(id.clone(), specification);
        }
        ComponentConstruction::External { binding } => {
            graph.snapshot.external_bindings.insert(id.clone(), binding);
        }
    }
    for specification in addition.resources {
        graph
            .snapshot
            .resources
            .insert(specification.id.clone(), specification);
    }
    graph
        .snapshot
        .component_resources
        .insert(id.clone(), resource_ids.clone());
    graph.resource_handles.extend(addition.bindings.resources);
    graph.next_resource_generation = next_resource_generation;
    graph.publish_desired();
    controller::update(graph, |state| {
        state.revision = revision;
        state.components.insert(
            id.clone(),
            ObservedComponent {
                generation,
                operation: OperationEpoch(0),
                read_epoch: OperationEpoch(0),
                revision,
                realization: RealizationState::Pending,
                lifecycle: ComponentLifecycle::Stopped,
                health: super::super::ComponentHealth::Unknown,
                failure: None,
                waiting_for: Vec::new(),
                deferred: false,
                exhausted: false,
                started: false,
                lifecycle_requested: false,
                skipped_inputs: 0,
                retries: 0,
                transition_time: chrono::Utc::now(),
            },
        );
        for id in state.components.keys().cloned().collect::<Vec<_>>() {
            // INVARIANT: unprocessed addition; validated addition; observed component; declared borrowed
            // resource
            #[allow(clippy::expect_used)]
            let node = state.components.get_mut(&id).expect("observed component");
            node.revision = revision;
        }
        for resource in resource_ids {
            state.resources.insert(
                resource.clone(),
                super::super::ObservedResource {
                    realization: if graph.resource_handles.contains_key(&resource) {
                        ResourceRealization::Created
                    } else {
                        ResourceRealization::Pending
                    },
                    generation: resource_generations[&resource],
                    revision,
                    transition_time: chrono::Utc::now(),
                    failure: None,
                },
            );
        }
        for resource in newly_bound {
            // INVARIANT: unprocessed addition; validated addition; observed component; declared borrowed
            // resource
            #[allow(clippy::expect_used)]
            let observed = state
                .resources
                .get_mut(&resource)
                .expect("declared borrowed resource");
            observed.realization = ResourceRealization::Created;
            observed.revision = revision;
            observed.failure = None;
            observed.transition_time = chrono::Utc::now();
        }
        if let Some(deployment) = &mut state.deployment {
            let deployment = Arc::make_mut(deployment);
            deployment.revision = revision;
            deployment
                .components
                .insert(id.clone(), super::super::CreationOutcome::NotAttempted);
        }
    });
    Ok((index, id, generation))
}

pub(super) fn validation_failure(id: &ComponentId, error: GraphError) -> GraphError {
    if matches!(error.underlying(), GraphError::Creation { component, .. } if component == id) {
        return error;
    }
    GraphError::Validation {
        component: id.clone(),
        source: anyhow::Error::new(error),
    }
}

pub(super) fn creation_phase(error: &GraphError) -> FailurePhase {
    match error.underlying() {
        GraphError::Validation { .. } => FailurePhase::Validation,
        _ => FailurePhase::Creation,
    }
}
