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
    ComponentLifecycle, FailurePhase, ObservedComponent, RealizationState, ResourceSpecification,
};
use tokio::sync::oneshot;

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
}

impl ComponentHandle {
    pub(crate) fn with_control(mut self, control: GraphControl) -> Self {
        self.control = control;
        self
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
        result.await.map_err(|_| GraphError::ControllerClosed)?
    }

    /// The component with the object of this handle.
    pub fn observed(&self) -> GraphResult<ObservedComponent> {
        self.component()
            .ok()
            .filter(|node| node.generation == self.generation)
            .ok_or(GraphError::StaleGeneration)
    }

    /// The component, whatever object it has now: a request is for the component.
    pub(crate) fn component(&self) -> GraphResult<ObservedComponent> {
        let observed = self.control.observed();
        let node = observed.components.get(&self.id);
        node.cloned().ok_or(GraphError::StaleGeneration)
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
        asked: controller::Asked,
    ) -> GraphResult<super::super::StartReport> {
        // The request goes to the controller also while the component is not built or waits
        // for a part: there it calls no hook and records that the component is to run (P9).
        self.creation_failure()?;
        let report = self.request_start(deadline, asked).await;
        let created = |report: &super::super::StartReport| {
            !matches!(
                report.components.get(&self.id),
                Some(super::super::StartOutcome::NotCreated)
            )
        };
        // A creation that failed while the request waited for it is the answer.
        if !report.as_ref().is_ok_and(created) {
            self.creation_failure()?;
        }
        report
    }

    /// The failure of the creation of this component, when it has one.
    fn creation_failure(&self) -> GraphResult<()> {
        let observed = self.component()?;
        match observed.failure {
            Some(failure) if observed.realization != RealizationState::Created => {
                Err(GraphError::Reported {
                    cause: failure.cause,
                })
            }
            _ => Ok(()),
        }
    }

    async fn request_start(
        &self,
        deadline: &super::super::OperationDeadline,
        asked: controller::Asked,
    ) -> GraphResult<super::super::StartReport> {
        self.control
            .lifecycle_request_until(deadline, |reply| controller::Command::HandleStart {
                component: self.id.clone(),
                generation: self.generation,
                asked,
                reply,
            })
            .await
    }

    pub async fn start(&self) -> GraphResult<()> {
        self.start_as(controller::Asked::Start).await
    }

    /// Starts the component after a retry, if it is to run. One that is not stays Stopped.
    pub(crate) async fn start_if_to_run(&self) -> GraphResult<()> {
        self.start_as(controller::Asked::Retry).await
    }

    async fn start_as(&self, asked: controller::Asked) -> GraphResult<()> {
        let deadline = self.lifecycle_deadline("start", self.control.startup_timeout)?;
        self.refuse_after_failed_creation("start")?;
        let report = match self.start_requested_until(&deadline, asked).await {
            Err(GraphError::OperationInProgress)
                if matches!(
                    self.component()?.lifecycle,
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
                // The component can have got a new object while the request waited, and that
                // one was started.
                let started = self.control.component_handle_by_id(&self.id)?;
                let started = started.wait_started();
                deadline
                    .wait("waiting for component readiness", true, started)
                    .await?
            }
            Some(super::super::StartOutcome::StartFailed(failure)) => Err(GraphError::Reported {
                cause: failure.cause.clone(),
            }),
            Some(
                super::super::StartOutcome::NotRequested
                | super::super::StartOutcome::InstanceNotRunning,
            ) if asked == controller::Asked::Retry => Ok(()),
            Some(super::super::StartOutcome::InstanceNotRunning) => {
                Err(GraphError::InstanceNotRunning)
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
        let state = self.component()?.state();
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
        let report = self
            .control
            .lifecycle_request_until(&deadline, |reply| controller::Command::HandleStop {
                component: self.id.clone(),
                generation: self.generation,
                reply,
            })
            .await?;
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
        })
    }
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
