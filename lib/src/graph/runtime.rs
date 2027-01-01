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

mod configuration;
mod inspection;
#[cfg(test)]
mod tests;

use super::engine::Asked;
use super::instance::GraphHandle;
use super::*;
use crate::{config::RuntimeConfig, DrasiLib};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock, Weak},
};

pub(crate) async fn build(
    config: Arc<RuntimeConfig>,
    observability: crate::observability::RuntimeObservability,
    management: crate::management::ManagementOptions,
) -> crate::Result<DrasiLib> {
    let mut core = DrasiLib::new_with_observability(config, observability);
    if let Err(error) = core.initialize_with_management(management).await {
        return Err(super::instance::cleanup_failed_instance(core, error.into()).await);
    }
    core.state_guard.mark_initialized();
    Ok(core)
}

/// Whether a component may still hold resources or process data, so stopping
/// the instance, or removing or replacing it, must stop it first.
fn needs_stop(observed: &ObservedComponent) -> bool {
    observed.build_queued()
        || observed.realization == RealizationState::Creating
        || observed.failure.is_some()
        || observed.exhausted
        || matches!(
            observed.lifecycle,
            ComponentLifecycle::Starting
                | ComponentLifecycle::Running
                | ComponentLifecycle::Stopping
                | ComponentLifecycle::Quiescing
                | ComponentLifecycle::Quiesced
                | ComponentLifecycle::Failed
        )
}

/// Rejects an explicit stop of a component that has nothing to stop.
///
/// A failed component is stoppable, so the stop can release what it retains
/// and acknowledge the failure.
fn ensure_stoppable(
    kind: &str,
    id: &ComponentId,
    observed: &ObservedComponent,
) -> anyhow::Result<()> {
    let stoppable = needs_stop(observed) || !observed.waiting_for.is_empty() || observed.to_run;
    match observed.lifecycle {
        _ if stoppable => Ok(()),
        ComponentLifecycle::Stopped => {
            anyhow::bail!("Cannot stop {kind} '{id}': it is already stopped")
        }
        lifecycle => anyhow::bail!("Cannot stop {kind} '{id}' while it is {lifecycle:?}"),
    }
}

fn public_kind(kind: &str) -> anyhow::Result<&'static str> {
    Ok(match kind {
        "source" => "source",
        "continuousModel" => "continuousModel",
        "reaction" => "reaction",
        _ => anyhow::bail!("unsupported component kind {kind}"),
    })
}

pub(crate) fn accept_waiting_start(
    report: StartReport,
    observed: &ObservedGraph,
) -> anyhow::Result<()> {
    if report.summary == OperationSummary::Completed {
        return Ok(());
    }
    let waiting = report.summary == OperationSummary::CompletedWithFailures
        && !report.components.is_empty()
        && report.components.iter().all(|(id, outcome)| match outcome {
            StartOutcome::StartFailed(_) => false,
            StartOutcome::NotCreated | StartOutcome::Blocked { .. } => observed
                .components
                .get(id)
                .is_some_and(|node| node.failure.is_none() && !node.waiting_for.is_empty()),
            _ => true,
        });
    if waiting {
        Ok(())
    } else {
        Err(LifecycleReportError::Start(report).into())
    }
}

/// The component that a cause of a failed start of the instance is about, as its context.
#[derive(Debug)]
struct About(ComponentId);

impl std::fmt::Display for About {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The components that `error`, of [`Runtime::start_graph_components`], says did not start.
/// `None`: it has a cause that is not about one component.
pub(crate) fn not_started(error: &anyhow::Error) -> Option<BTreeSet<ComponentId>> {
    if let Some(About(id)) = error.downcast_ref() {
        return Some(BTreeSet::from([id.clone()]));
    }
    if let Some(LifecycleReportError::Start(report)) = error.downcast_ref() {
        let outcomes = report.components.iter();
        let failed = outcomes.filter(|(_, outcome)| {
            matches!(
                outcome,
                StartOutcome::StartFailed(_)
                    | StartOutcome::NotCreated
                    | StartOutcome::Blocked { .. }
            )
        });
        return Some(failed.map(|(id, _)| id.clone()).collect());
    }
    let failures = error.downcast_ref::<crate::error::OperationFailures>()?;
    let mut all = BTreeSet::new();
    for failure in failures.failures() {
        all.extend(not_started(failure)?);
    }
    Some(all)
}

fn index_resource_id(name: &str) -> GraphResult<ResourceId> {
    let encoded: String = name.bytes().map(|byte| format!("{byte:02x}")).collect();
    Ok(ResourceId::try_new(format!("instance.index/{encoded}"))?)
}

pub(crate) struct Runtime {
    pub(crate) observability: crate::observability::RuntimeObservability,
    config: Arc<RuntimeConfig>,
    parent: OnceLock<GraphHandle>,
    instance_owner: OnceLock<Weak<super::instance::InstanceGraph>>,
    configuration_owner: OnceLock<Weak<OnceLock<crate::management::Management>>>,
    logs: Arc<crate::observability::ComponentLogRegistry>,
    /// Check point 2 at each build, shared with the graph (5.5).
    creation_check: super::engine::CreationCheckSlot,
}

impl Runtime {
    /// See `HostFacts::runs_a_logged_graph`.
    #[cfg(test)]
    pub(crate) fn runs_a_logged_graph(&self) -> bool {
        self.config.runs_a_logged_graph
    }

    /// Installs check point 2, which each build of a component makes (5.5).
    ///
    /// Fails when a panic poisoned the creation-check slot.
    pub(crate) fn set_creation_check(
        &self,
        check: Arc<dyn super::engine::CreationCheck>,
    ) -> std::result::Result<(), drasi_contracts::sync::Poisoned> {
        use drasi_contracts::sync::RwLockExt;
        *self.creation_check.write_checked("creation check")? = Some(check);
        Ok(())
    }

    pub(crate) fn public_control(self: &Arc<Self>) -> anyhow::Result<GraphControl> {
        let owner = Arc::downgrade(self);
        Ok(self
            .control()?
            .with_name_editor(move |id, generation, name| {
                let owner = owner.clone();
                Box::pin(async move {
                    owner
                        .upgrade()
                        .ok_or(GraphError::ControllerClosed)?
                        .rename_owned_at(id, generation, name)
                        .await
                        .map_err(|source| GraphError::ReferenceResolution { source })
                })
            }))
    }

    pub(crate) fn public_handle(
        self: &Arc<Self>,
        handle: ComponentHandle,
    ) -> anyhow::Result<ComponentHandle> {
        Ok(handle.with_control(self.public_control()?))
    }

    pub(crate) fn new(
        config: Arc<RuntimeConfig>,
        logs: Arc<crate::observability::ComponentLogRegistry>,
        observability: crate::observability::RuntimeObservability,
    ) -> Arc<Self> {
        Arc::new(Self {
            observability,
            config,
            parent: OnceLock::new(),
            instance_owner: OnceLock::new(),
            configuration_owner: OnceLock::new(),
            logs,
            creation_check: Default::default(),
        })
    }

    pub(crate) async fn initialize(
        self: &Arc<Self>,
        graph_owner: &Arc<super::instance::InstanceGraph>,
    ) -> anyhow::Result<()> {
        let mut builder = Graph::builder("__drasi_lib_runtime__")
            .graph_clock(self.config.graph_clock.clone())
            .with_observability(self.observability.clone())
            .activation_timeout(
                self.config
                    .activation_timeout_ms
                    .map_or(DEFAULT_ACTIVATION_TIMEOUT, std::time::Duration::from_millis),
            )
            .startup_timeout(
                self.config
                    .startup_timeout_ms
                    .map_or(DEFAULT_STARTUP_TIMEOUT, std::time::Duration::from_millis),
            )
            .shutdown_timeout(
                self.config
                    .shutdown_timeout_ms
                    .map_or(DEFAULT_SHUTDOWN_TIMEOUT, std::time::Duration::from_millis),
            )
            .construction_timeout(self.config.construction_timeout_ms.map_or(
                DEFAULT_CONSTRUCTION_TIMEOUT,
                std::time::Duration::from_millis,
            ))
            .resource_construction_timeout(self.config.resource_construction_timeout_ms.map_or(
                DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
                std::time::Duration::from_millis,
            ))
            .cleanup_timeout(
                self.config
                    .cleanup_timeout_ms
                    .map_or(DEFAULT_CLEANUP_TIMEOUT, std::time::Duration::from_millis),
            )
            .retry_limit(
                self.config
                    .retry_limit
                    .unwrap_or(crate::graph::DEFAULT_RETRY_LIMIT),
            );
        for (name, provider) in self.config.state_stores.providers() {
            // Provider names are configuration keys, not validated graph identifiers.
            let id = index_resource_id(name)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    purpose: ResourcePurpose::StateStore,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(id.as_str()),
                })?
                .provide_resource(
                    id,
                    QueryStateStoreResource::handle(ResourcePurpose::StateStore, provider.clone()),
                )?;
        }
        let mut graph = builder.build()?;
        graph.set_component_identity_policy(self.config.allow_external_component_ids);
        graph.set_creation_check(self.creation_check.clone());
        graph.waits_for_the_instance();

        let handle = graph_owner.initialize(graph).await?;
        self.parent
            .set(handle.clone())
            .map_err(|_| anyhow::anyhow!("runtime already initialized"))?;
        self.instance_owner
            .set(Arc::downgrade(graph_owner))
            .map_err(|_| anyhow::anyhow!("instance ownership was already attached"))?;
        handle.start().await?;
        Ok(())
    }
    fn parent(&self) -> anyhow::Result<GraphHandle> {
        self.parent
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("runtime is not initialized"))
    }

    pub(crate) fn control(&self) -> anyhow::Result<GraphControl> {
        Ok(self.parent()?.control())
    }

    async fn retry_creation(
        &self,
        control: &GraphControl,
        component: &ComponentId,
    ) -> anyhow::Result<()> {
        // The retry is asked for: it is made although the graph's own
        // retries are used up, and it starts their count again.
        let before = control.object_of(component);
        control.request_retry(component);
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
        let status = owner.retry().await?;
        anyhow::ensure!(
            status.error.is_none(),
            "creation retry failed: {:?}",
            status.error
        );
        // One that a panic damaged gets its new object beside the damaged one.
        control.new_object_settles(component, before).await?;
        Ok(())
    }

    /// Starts the component, and gives what the start has come to.
    pub(crate) async fn start_component(
        self: &Arc<Self>,
        id: &ComponentId,
        kind: &str,
    ) -> anyhow::Result<StartOutcome> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let kind = public_kind(kind)?;
        let observed = self.component_observation_at(&publication, id, kind)?;
        // The states in which a start is not valid (`spec/component_state.qnt`).
        let state = observed.state();
        anyhow::ensure!(
            !matches!(
                state,
                LifecycleState::CreationFailed
                    | LifecycleState::Stopping
                    | LifecycleState::Disposing
            ) && !observed.clean_up_failed(),
            GraphError::RequestRefused {
                component: id.clone(),
                request: "start",
                state,
            }
        );
        self.start_again(id, kind, Asked::Start).await
    }

    /// Carries out a retry request: a failed creation is built again, a failed component is
    /// started again, and a `stop` or a `dispose` that failed is called again. A new object
    /// that could not be built is built again, whatever the state of the component. A retry
    /// does not say whether the component is to run, so one that is not stays Stopped.
    pub(crate) async fn retry_component(
        self: &Arc<Self>,
        id: &ComponentId,
        kind: &str,
    ) -> anyhow::Result<()> {
        let control = self.control()?;
        let kind = public_kind(kind)?;
        let publication = control.registry_snapshot();
        let observed = self.component_observation_at(&publication, id, kind)?;
        if !observed.clean_up_failed() {
            // One that waits for what is absent has nothing to retry: the object that the
            // component has is started again.
            let new_object = publication.new_objects.get(id);
            if new_object.is_some_and(|object| object.waits_for.is_empty()) {
                return Ok(control.retry_new_object(id).await?);
            }
            return self.retries_the_start(id, kind).await;
        }
        // A stop for the exchange of its object takes back no start: the new one is to run
        // as the old one was. An old one waits for this `stop` too.
        let has_another_object = publication.new_objects.contains_key(id);
        let before = Some(observed.generation);
        control.request_retry(id);
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
        let status = owner.retry().await?;
        // The component is not in the graph after a removal.
        let failed = control.observed().components.get(id).and_then(|node| {
            let failure = node.failure.clone().filter(|_| node.clean_up_failed())?;
            Some(failure.cause)
        });
        if let Some(cause) = failed {
            return Err(GraphError::Reported { cause }.into());
        }
        if let Some(error) = status.error {
            anyhow::bail!("the clean-up is not done: {error}");
        }
        if observed.is_failed_creation() {
            return self.retries_the_start(id, kind).await;
        }
        if has_another_object {
            control.new_object_settles(id, before).await?;
        }
        Ok(())
    }

    /// The start of a retry. A component that is not to run stays Stopped.
    async fn retries_the_start(
        self: &Arc<Self>,
        id: &ComponentId,
        kind: &'static str,
    ) -> anyhow::Result<()> {
        match self.start_again(id, kind, Asked::Retry).await? {
            StartOutcome::StartFailed(ComponentFailure { cause, .. }) => {
                Err(GraphError::Reported { cause }.into())
            }
            StartOutcome::NotCreated | StartOutcome::Blocked { .. } => {
                Err(GraphError::StartupIncomplete.into())
            }
            StartOutcome::Started
            | StartOutcome::AlreadyRunning
            | StartOutcome::NotRequested
            | StartOutcome::InstanceNotRunning => Ok(()),
        }
    }

    async fn start_again(
        self: &Arc<Self>,
        id: &ComponentId,
        kind: &'static str,
        asked: Asked,
    ) -> anyhow::Result<StartOutcome> {
        let starts = |handle: ComponentHandle| async move {
            handle.starts(asked).await.map_err(anyhow::Error::from)
        };
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let observed = self.component_observation_at(&publication, id, kind)?;
        anyhow::ensure!(
            !matches!(
                observed.lifecycle,
                ComponentLifecycle::Starting
                    | ComponentLifecycle::Running
                    | ComponentLifecycle::Stopping
            ) || observed.failure.is_some()
                || observed.exhausted,
            "Component '{id}' cannot start while it is {:?}",
            observed.lifecycle
        );
        let component = id.clone();
        let handle = control.component_handle_by_id(&component)?;
        if observed.realization == RealizationState::CreationFailed {
            // The component is built again first and then started. A
            // creation that is still failed is the result of the call.
            self.retry_creation(&control, &component).await?;
            let handle = control.component_handle_by_id(&component)?;
            let retried = handle.component()?;
            if retried.realization == RealizationState::CreationFailed {
                if let Some(failure) = &retried.failure {
                    return Err(GraphError::Reported {
                        cause: failure.cause.clone(),
                    }
                    .into());
                }
            }
            return starts(handle).await;
        }
        if observed.is_damaged() {
            if asked == Asked::Retry {
                self.retry_creation(&control, &component).await?;
                return starts(control.component_handle_by_id(&component)?).await;
            }
            return self.starts_another_object(&control, &handle).await;
        }
        starts(handle).await
    }

    /// A person starts a component whose object is damaged. The request has its place among the
    /// others from here on, and begins when the component has another object.
    async fn starts_another_object(
        &self,
        control: &GraphControl,
        handle: &ComponentHandle,
    ) -> anyhow::Result<StartOutcome> {
        let (settles, has_settled) = tokio::sync::watch::channel(false);
        let started = handle.starts_with_another_object(has_settled);
        let built = async {
            let built = self.retry_creation(control, handle.id()).await;
            settles.send_replace(true);
            // The controller looks at the requests that wait again.
            control.caught_up().await?;
            built
        };
        tokio::pin!(started, built);
        let (outcome, built) = tokio::select! {
            biased;
            outcome = &mut started => match outcome? {
                // There is no other object to start. The build says why, when it has failed.
                blocked @ StartOutcome::Blocked { .. } => (blocked, built.await),
                // A stop that came after it does not wait for the build.
                outcome => return Ok(outcome),
            },
            built = &mut built => (started.await?, built),
        };
        if matches!(outcome, StartOutcome::Blocked { .. }) {
            built?;
        }
        Ok(outcome)
    }

    pub(crate) async fn stop_component(&self, id: &ComponentId, kind: &str) -> anyhow::Result<()> {
        let control = self.control()?;
        let kind = public_kind(kind)?;
        let publication = control.registry_snapshot();
        let observed = self.component_observation_at(&publication, id, kind)?;
        // The states in which a stop is not valid (`spec/component_state.qnt`). One that is
        // to run is stoppable while it is Stopped, and is not started any more then.
        let state = observed.state();
        let rests = state == LifecycleState::Stopped && !needs_stop(observed) && !observed.to_run;
        anyhow::ensure!(
            !rests
                && !matches!(
                    state,
                    LifecycleState::CreationFailed | LifecycleState::Disposing
                ),
            GraphError::RequestRefused {
                component: id.clone(),
                request: "stop",
                state,
            }
        );
        ensure_stoppable(kind, id, observed)?;
        let handle = control.component_handle_by_id(id)?;
        let damaged = observed.is_damaged();
        let is_built_by_the_graph = publication.desired.specifications.contains_key(id);
        let stopped = handle.stop().await;
        if damaged && is_built_by_the_graph {
            // The object cannot be used again. The next one is built, and it is not started
            // (`requestStopDamaged`).
            return self.retry_creation(&control, id).await;
        }
        if damaged {
            // The program gave the object, so the failure stays until it gives another one.
            return Ok(());
        }
        stopped?;
        if observed.clean_up_failed() {
            // A removal that waited for this `stop` goes on.
            let owner = self.configuration_owner()?;
            if let Some(owner) = owner.get() {
                owner.retry().await?;
            }
        }
        Ok(())
    }

    /// Starts what is to run, for a start of the instance. It ends no failure: a component that
    /// is Failed stays so, with a damaged object too (`start` in `spec/drasilib_unit.qnt`). The
    /// reconciliation that follows creates again what could not be created.
    pub(crate) async fn start_graph_components(&self, managed: bool) -> anyhow::Result<()> {
        let control = self.control()?;
        control.instance_starts().await?;
        let publication = control.registry_snapshot();
        let desired = &publication.desired;
        let selected: Vec<_> = desired
            .nodes
            .iter()
            .map(|node| node.descriptor.id().clone())
            .filter(|id| {
                desired
                    .lifecycle_policies
                    .get(id)
                    .is_some_and(|policy| policy.auto_start)
            })
            .collect();
        let mut ready = Vec::new();
        let mut failures = Vec::new();
        for id in selected {
            let mut handle = control.component_handle_by_id(&id)?;
            let initial = handle.component()?;
            // The graph can build no other object for one that the program supplied.
            let needs_another =
                initial.is_damaged() || initial.realization == RealizationState::CreationFailed;
            if needs_another && desired.has_a_supplied_object(&id) {
                let failure = anyhow::anyhow!(
                    "it has failed, and the program supplied its object; {}",
                    crate::application::supplied::ADD_AGAIN
                );
                failures.push(failure.context(About(id)));
                continue;
            }
            // A start request is not valid after a failed creation: the
            // request there is a retry. The start of the instance makes that
            // retry for a failure that can pass: the reconciliation that
            // follows this sweep retries a managed component, and this sweep
            // retries any other.
            if initial.realization == RealizationState::CreationFailed
                && initial.retried_by_reconciliation()
            {
                if managed {
                    // The start of the instance is a request: the retry is
                    // made although the graph's own retries are used up.
                    control.request_retry(&id);
                    continue;
                }
                let preview = control
                    .preview(
                        control.desired_snapshot().revision,
                        vec![DesiredMutation::Retry(GraphSelection::Exact(vec![id.clone()]))],
                    )
                    .await?;
                let report = control
                    .reconcile(preview, TopologyBindings::default())
                    .await?;
                report.ensure_committed()?;
                handle = control.component_handle_by_id(&id)?;
            }
            let mut changes = control.subscribe_observed();
            let settled = tokio::select! {
                result = changes.wait_for(|state| {
                    state.components.get(&id).is_none_or(|node| {
                        node.generation != handle.generation()
                            || !(node.build_queued()
                                || node.realization == RealizationState::Creating)
                    })
                }) => result.map(|_| ()).map_err(anyhow::Error::from),
                // With another object it is as it is read below.
                result = handle.wait_created() => match result {
                    Err(GraphError::StaleGeneration) => Ok(()),
                    result => result.map_err(anyhow::Error::from),
                },
            };
            if let Err(error) = settled {
                failures.push(error.context(About(id)));
                continue;
            }
            let observed = match handle.component() {
                Ok(observed) => observed,
                Err(error) => {
                    failures.push(anyhow::Error::new(error).context(About(id)));
                    continue;
                }
            };
            // Only a start request for that one component ends its error (G9).
            if let Some(failure) = observed.failure {
                failures.push(
                    anyhow::Error::new(GraphError::Reported {
                        cause: failure.cause,
                    })
                    .context(About(id)),
                );
            } else if observed.realization == RealizationState::Created
                || !observed.waiting_for.is_empty()
            {
                ready.push(handle);
            } else {
                let failure = anyhow::anyhow!("creation is {:?}", observed.realization);
                failures.push(failure.context(About(id)));
            }
        }
        if !ready.is_empty() {
            for handle in &ready {
                handle.component()?;
            }
            let report = control
                .start_members(
                    ready
                        .into_iter()
                        .map(|handle| (handle.id().clone(), handle.generation()))
                        .collect(),
                )
                .await?;
            if let Err(error) = accept_waiting_start(report, &control.observed()) {
                failures.push(error);
            }
        }
        if !failures.is_empty() {
            return Err(
                crate::error::OperationFailures::new("component startup failed", failures).into(),
            );
        }
        Ok(())
    }

    /// Waits until each of `components` runs, has a failure on record, or rests: a start of the
    /// instance answers with what became of those that the graph tried again.
    pub(crate) async fn have_an_end(
        &self,
        components: &BTreeSet<ComponentId>,
    ) -> anyhow::Result<()> {
        let mut publications = self.control()?.subscribe_registry();
        let ended = publications.wait_for(|publication| {
            components.iter().all(|id| {
                let node = publication.observed.components.get(id);
                node.is_none_or(|node| node.failure.is_some())
                    || !crate::lib_core::api::is_changing(publication, id)
            })
        });
        ended.await.map_err(|_| GraphError::ControllerClosed)?;
        Ok(())
    }

    /// Whether a component is not at rest, so that a stop is still to be completed.
    pub(crate) fn stop_is_due(&self) -> bool {
        self.control().map_or(true, |control| {
            let observed = control.observed();
            observed.components.values().any(|node| {
                node.realization == RealizationState::Created
                    && !matches!(
                        node.lifecycle,
                        ComponentLifecycle::Stopped | ComponentLifecycle::Failed
                    )
            })
        })
    }

    /// Stops the instance. The graph is told of it also when it has no component, so that it
    /// starts nothing that is added later.
    pub(crate) async fn stop_all(&self) -> anyhow::Result<()> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let members: BTreeMap<_, _> = publication
            .desired
            .nodes
            .iter()
            .map(|node| {
                let id = node.descriptor.id().clone();
                let generation = publication.observed.components[&id].generation;
                (id, generation)
            })
            .collect();
        let failure = match control.stop_members(members).await {
            Ok(report) if report.summary == OperationSummary::Completed => return Ok(()),
            Ok(report) => LifecycleReportError::Stop(report).into(),
            Err(error) => anyhow::Error::new(error),
        };
        Err(crate::error::OperationFailures::new("stop failed", vec![failure]).into())
    }
    pub(crate) async fn shutdown(
        &self,
        deadline: &crate::graph::OperationDeadline,
    ) -> anyhow::Result<()> {
        if let Some(parent) = self.parent.get() {
            parent.shutdown_until(deadline).await?;
        }
        Ok(())
    }

    pub(crate) async fn shutdown_completion(&self) -> crate::ShutdownCompletion {
        match self.parent.get() {
            Some(parent) => parent.shutdown_completion().await,
            None => crate::ShutdownCompletion::Complete,
        }
    }
}
