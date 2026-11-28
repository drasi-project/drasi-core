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
mod events;
#[cfg(test)]
mod group_lifecycle_tests;
mod inspection;
pub(crate) mod managed;
pub(crate) mod native_query;
mod query_assembly;
mod snapshot;
#[cfg(test)]
mod tests;

use super::instance::ComputationHandle;
use super::v1::*;
use crate::{
    config::{AssignedQueryConfig as QueryConfig, RuntimeConfig},
    queries::Query as QueryTrait,
    ComponentStatus, DrasiLib,
};
pub(crate) use native_query::NativeQuery;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, OnceLock, Weak},
};
use tokio::sync::{watch, Mutex};

/// Components declared on the builder, accepted when the instance initializes.
pub(crate) struct InitialDeclarations {
    pub(crate) native: Vec<Arc<super::instance::PendingComponents>>,
    pub(crate) native_factories: Vec<super::components::ComponentBatchDeclaration>,
}

pub(crate) async fn build(
    config: Arc<RuntimeConfig>,
    declarations: InitialDeclarations,
    observability: crate::observability::RuntimeObservability,
    query_factory: Option<Arc<dyn ComponentFactory>>,
    management: crate::management::ManagementOptions,
    #[cfg(feature = "test-support")] test_controls: BTreeMap<
        ComponentName,
        crate::test_support::QueryTestControl,
    >,
) -> crate::Result<DrasiLib> {
    let InitialDeclarations {
        native,
        native_factories,
    } = declarations;
    let mut core = DrasiLib::new_with_observability(
        config.clone(),
        // Query plugins own their middleware implementations.
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        observability,
    );
    for batch in &native {
        core.instance_graph.retain_pending(batch.clone());
    }
    if let Some(factory) = query_factory {
        core.register_query_factory(factory)?;
    }
    #[cfg(feature = "test-support")]
    core.computation_runtime
        .test_controls
        .set(test_controls)
        .map_err(|_| crate::DrasiError::invalid_state("test controls already configured"))?;
    let setup = async {
        core.initialize_with_management(management).await?;
        for batch in &native {
            batch.attach_control(core.instance_graph.get().await?.control());
        }
        if !config.queries.is_empty() || !native.is_empty() || !native_factories.is_empty() {
            let owner = core
                .management
                .get()
                .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
            let receipt = owner
                .accept_auto(crate::management::AuthoringOperation::Initial {
                    queries: config.queries.clone(),
                    native,
                    native_factories,
                })
                .await?;
            if let Some(creation) = receipt.creation {
                for component in creation.components {
                    owner.wait_declared(&component.id).await?;
                }
            }
        }
        core.state_guard.mark_initialized();
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = setup {
        return Err(super::instance::cleanup_failed_instance(core, error.into()).await);
    }
    Ok(core)
}

/// Whether a component may still hold resources or process data, so stopping
/// the instance, or removing or replacing it, must stop it first.
fn needs_stop(observed: &ObservedComponent) -> bool {
    matches!(
        observed.realization,
        RealizationState::Pending | RealizationState::Creating
    ) || observed.failure.is_some()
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
    let stoppable = needs_stop(observed) || !observed.waiting_for.is_empty();
    match observed.lifecycle {
        _ if stoppable => Ok(()),
        ComponentLifecycle::Stopped => {
            anyhow::bail!("Cannot stop {kind} '{id}': it is already stopped")
        }
        lifecycle => anyhow::bail!("Cannot stop {kind} '{id}' while it is {lifecycle:?}"),
    }
}

fn is_active(observed: &ObservedComponent) -> bool {
    matches!(
        observed.lifecycle,
        ComponentLifecycle::Starting | ComponentLifecycle::Running
    ) && !observed.exhausted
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

fn index_resource_id(name: &str) -> GraphResult<ResourceId> {
    let encoded: String = name.bytes().map(|byte| format!("{byte:02x}")).collect();
    Ok(ResourceId::try_new(format!("instance.index/{encoded}"))?)
}

pub(crate) struct Runtime {
    #[cfg(test)]
    source_schema_capture_test: std::sync::Mutex<Option<Arc<inspection::SourceSchemaCaptureTest>>>,
    observability: crate::observability::RuntimeObservability,
    #[cfg(feature = "test-support")]
    test_controls: OnceLock<BTreeMap<ComponentName, crate::test_support::QueryTestControl>>,
    config: Arc<RuntimeConfig>,
    middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    query_factory: OnceLock<Arc<dyn ComponentFactory>>,
    events: Arc<events::Events>,
    parent: OnceLock<ComputationHandle>,
    instance_owner: OnceLock<Weak<super::instance::InstanceGraph>>,
    configuration_owner: OnceLock<Weak<OnceLock<crate::management::Management>>>,
    mutations: Mutex<()>,
    changed: watch::Sender<u64>,
    logs: Arc<crate::observability::ComponentLogRegistry>,
}

impl Runtime {
    pub(crate) fn public_control(self: &Arc<Self>) -> anyhow::Result<GraphControl> {
        let owner = Arc::downgrade(self);
        let rename_owner = owner.clone();
        Ok(self
            .control()?
            .with_dependency_refresh(move || {
                let owner = owner.clone();
                Box::pin(async move {
                    let owner = owner.upgrade().ok_or(GraphError::ControllerClosed)?;
                    owner
                        .refresh_pending_query_inputs()
                        .await
                        .map_err(|source| GraphError::ReferenceResolution { source })
                })
            })
            .with_name_editor(move |id, generation, name| {
                let owner = rename_owner.clone();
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
        middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
        logs: Arc<crate::observability::ComponentLogRegistry>,
        observability: crate::observability::RuntimeObservability,
    ) -> Arc<Self> {
        Arc::new(Self {
            #[cfg(test)]
            source_schema_capture_test: std::sync::Mutex::new(None),
            observability,
            #[cfg(feature = "test-support")]
            test_controls: OnceLock::new(),
            config,
            middleware,
            query_factory: OnceLock::new(),
            events: events::Events::new(),
            parent: OnceLock::new(),
            instance_owner: OnceLock::new(),
            configuration_owner: OnceLock::new(),
            mutations: Mutex::new(()),
            changed: watch::channel(0).0,
            logs,
        })
    }

    pub(crate) fn event_sender(&self) -> crate::component_events::ComponentEventBroadcastSender {
        self.events.broadcast.clone()
    }

    pub(crate) async fn initialize(
        self: &Arc<Self>,
        graph_owner: &Arc<super::instance::InstanceGraph>,
    ) -> anyhow::Result<()> {
        let mut builder = ComputationGraph::builder("__drasi_lib_runtime__")
            .feedback_shutdown(self.config.feedback_shutdown)
            .with_observability(self.observability.clone())
            .activation_timeout(std::time::Duration::from_secs(
                self.config
                    .activation_timeout_secs
                    .unwrap_or(DEFAULT_ACTIVATION_TIMEOUT.as_secs()),
            ))
            .startup_timeout(std::time::Duration::from_secs(
                self.config
                    .startup_timeout_secs
                    .unwrap_or(DEFAULT_STARTUP_TIMEOUT.as_secs()),
            ))
            .shutdown_timeout(std::time::Duration::from_secs(
                self.config
                    .shutdown_timeout_secs
                    .unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT.as_secs()),
            ))
            .construction_timeout(std::time::Duration::from_secs(
                self.config
                    .construction_timeout_secs
                    .unwrap_or(DEFAULT_CONSTRUCTION_TIMEOUT.as_secs()),
            ))
            .resource_construction_timeout(std::time::Duration::from_secs(
                self.config
                    .resource_construction_timeout_secs
                    .unwrap_or(DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT.as_secs()),
            ))
            .cleanup_timeout(std::time::Duration::from_secs(
                self.config
                    .cleanup_timeout_secs
                    .unwrap_or(DEFAULT_CLEANUP_TIMEOUT.as_secs()),
            ));
        for (name, provider) in self.config.index_providers.providers() {
            // Provider names are configuration keys, not validated graph identifiers.
            let id = index_resource_id(name)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::IndexBackend,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(id.as_str()),
                })?
                .provide_resource(
                    id,
                    QueryIndexProviderResource::handle(
                        ResourceRole::IndexBackend,
                        provider.clone(),
                    ),
                )?;
        }
        let mut graph = builder.build()?;
        graph.set_component_identity_policy(self.config.allow_external_component_ids);
        let observer: Arc<dyn PublicationObserver> = self.events.clone();
        graph.inspector().observe(&observer);

        let handle = graph_owner.initialize(graph).await?;
        self.parent
            .set(handle.clone())
            .map_err(|_| anyhow::anyhow!("native runtime already initialized"))?;
        self.instance_owner
            .set(Arc::downgrade(graph_owner))
            .map_err(|_| anyhow::anyhow!("instance ownership was already attached"))?;
        handle.start().await?;
        Ok(())
    }
    fn parent(&self) -> anyhow::Result<ComputationHandle> {
        self.parent
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("native runtime is not initialized"))
    }
    pub(crate) fn query_factory(&self) -> Option<Arc<dyn ComponentFactory>> {
        self.query_factory.get().cloned()
    }

    pub(crate) fn register_query_factory(
        &self,
        factory: Arc<dyn ComponentFactory>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            factory.descriptor().role == ComponentRole::Transformer
                && factory.query_authoring().is_some(),
            "selected factory does not support query authoring"
        );
        if let Err(requested) = self.query_factory.set(factory) {
            anyhow::ensure!(self.query_factory.get().is_some_and(|current| Arc::ptr_eq(current, &requested)),
                "query factory is already registered; create a new instance to select another implementation");
        }
        Ok(())
    }

    pub(crate) fn bind_query_input_subscriptions(
        &self,
        batch: &mut ComponentBatch,
    ) -> anyhow::Result<()> {
        let mut subscriptions = BTreeSet::new();
        let publication = self.control()?.registry_snapshot();
        for node in &batch.definition.components {
            let ComponentConstruction::Factory(spec) = &node.construction else {
                continue;
            };
            let factory = batch
                .bindings
                .factories
                .get(&spec.implementation)
                .cloned()
                .or_else(|| publication.factory(&spec.implementation));
            if factory.is_none_or(|factory| factory.query_authoring().is_none()) {
                continue;
            }
            let config = match spec.configuration.get("query_config") {
                Some(ConfigurationValue::Literal(value)) => {
                    match serde_json::from_value::<QueryConfig>(value.clone()) {
                        Ok(config) => config,
                        Err(error) => {
                            log::debug!(
                                "Query '{}' configuration is pending component validation: {error}",
                                node.descriptor.id()
                            );
                            continue;
                        }
                    }
                }
                _ => continue,
            };
            for source in config.inputs {
                let Some(producer) = source.component.as_id() else {
                    continue;
                };
                if batch
                    .definition
                    .relationships
                    .iter()
                    .chain(batch.definition.boundary_relationships.iter())
                    .any(|relationship| {
                        &relationship.definition.from.component == producer
                            && relationship.definition.to.component == *node.descriptor.id()
                    })
                {
                    continue;
                }
                if !spec.dependencies.contains_key("declaration") {
                    continue;
                }
                subscriptions.insert((producer.clone(), node.descriptor.id().clone()));
            }
        }
        for subscription in subscriptions {
            if !batch.definition.subscriptions.contains(&subscription) {
                batch.definition.subscriptions.push(subscription);
            }
        }
        Ok(())
    }

    pub(crate) fn infrastructure_resources(
        &self,
        publication: &GraphRegistrySnapshot,
        declared: &BTreeSet<&str>,
    ) -> anyhow::Result<BTreeSet<ResourceId>> {
        let mut resources = BTreeSet::new();
        for (name, _) in self.config.index_providers.providers() {
            resources.insert(index_resource_id(name)?);
        }
        for (id, specification) in &publication.desired.specifications {
            if declared.contains(id.as_str()) {
                resources.extend(specification.dependencies.values().flatten().cloned());
                resources.extend(
                    publication
                        .desired
                        .component_resources
                        .get(id)
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
            }
        }
        resources.extend(
            publication
                .desired
                .select(GraphSelection::Exact(
                    declared
                        .iter()
                        .map(|id| ComponentId::try_new(*id))
                        .collect::<std::result::Result<Vec<_>, _>>()?,
                ))?
                .resources
                .into_iter()
                .map(|resource| resource.id),
        );
        Ok(resources)
    }
    pub(crate) fn inspector(&self) -> anyhow::Result<ComputationInspector> {
        Ok(self.parent()?.inspector())
    }
    pub(crate) fn control(&self) -> anyhow::Result<GraphControl> {
        Ok(self.parent()?.control())
    }
    fn notify(&self) {
        self.changed
            .send_modify(|value| *value = value.wrapping_add(1));
    }

    pub(super) fn native_result_catalog(
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
        api: &QueryApi,
    ) -> anyhow::Result<QueryResultsCatalog> {
        anyhow::ensure!(
            &api.config.id == id,
            "query read capability belongs to another component"
        );
        let catalog = api
            .catalog
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Query '{id}' has no configured result outlet"))?;
        let outlet_factory = QueryResultsOutletFactory::default()
            .descriptor()
            .implementation
            .clone();
        let connected = publication
            .desired
            .edges
            .iter()
            .filter(|edge| &edge.definition.from.component == id)
            .filter_map(|edge| {
                publication
                    .desired
                    .specifications
                    .get(&edge.definition.to.component)
            })
            .filter(|spec| spec.implementation == outlet_factory)
            .flat_map(|spec| spec.dependencies.get("catalog").into_iter().flatten());
        for resource in connected {
            let supplied = publication
                .resource(resource)?
                .get::<QueryResultsCatalog>()?;
            if supplied.same_registry(catalog) {
                return Ok(catalog.clone());
            }
        }
        anyhow::bail!("Query '{id}' has no configured result subscription outlet");
    }

    pub(crate) async fn add_query(
        self: &Arc<Self>,
        config: crate::config::QueryConfig,
        _start: bool,
    ) -> anyhow::Result<ComponentHandle> {
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is not initialized"))?;
        let definition = crate::management::QueryDefinition::new(config)?;
        let receipt = owner
            .accept_auto(crate::management::AuthoringOperation::Definitions(
                crate::management::ConfigurationRequest::adding([
                    crate::management::NewComponentDefinition::Query(definition),
                ]),
            ))
            .await?;
        let id = receipt
            .creation
            .as_ref()
            .and_then(|creation| creation.components.first())
            .ok_or_else(|| anyhow::anyhow!("accepted query has no identity assignment"))?
            .id
            .clone();
        owner.wait_declared(&id).await?;
        self.component_handle(&id)
    }
    pub(crate) async fn declare_query(
        self: &Arc<Self>,
        config: crate::config::QueryConfig,
    ) -> anyhow::Result<()> {
        self.add_query(config, false).await.map(|_| ())
    }

    async fn retry_creation(
        &self,
        control: &GraphControl,
        revision: GraphRevision,
        node: &ComponentId,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            control.desired_snapshot().revision == revision,
            GraphError::StaleGeneration
        );
        let generation = control.component_handle_by_id(node)?.generation();
        let stopped = control
            .stop_members(BTreeMap::from([(node.clone(), generation)]))
            .await?;
        anyhow::ensure!(
            stopped.summary == OperationSummary::Completed,
            LifecycleReportError::Stop(stopped)
        );
        let owner = self.configuration_owner()?;
        let owner = owner
            .get()
            .ok_or_else(|| anyhow::anyhow!("configuration owner is unavailable"))?;
        let status = owner.reconcile().await?;
        anyhow::ensure!(
            status.error.is_none(),
            "native creation retry failed: {:?}",
            status.error
        );
        Ok(())
    }

    pub(crate) async fn start_component(
        self: &Arc<Self>,
        id: &ComponentId,
        kind: &str,
    ) -> anyhow::Result<()> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let kind = match kind {
            "source" => "source",
            "query" => "query",
            "reaction" => "reaction",
            _ => anyhow::bail!("unsupported component kind {kind}"),
        };
        let observed = self.component_observation_at(&publication, id, kind)?;
        if kind == "query" {
            let query = id.clone();
            if self
                .query_declarations_at(&publication)?
                .contains_key(&query)
            {
                let handle = control.component_handle_by_id(&query)?;
                return self.start_query_handle(&handle).await;
            }
            return native_query::start_query(&control, &id.clone(), None).await;
        }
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
        anyhow::ensure!(
            handle.generation() == observed.generation,
            GraphError::StaleGeneration
        );
        if observed.realization == RealizationState::CreationFailed {
            self.retry_creation(&control, publication.desired.revision, &component)
                .await?;
            return control
                .component_handle_by_id(&component)?
                .start()
                .await
                .map_err(Into::into);
        }
        if observed.failure.is_some() || observed.lifecycle == ComponentLifecycle::Failed {
            handle.stop().await?;
        }
        handle.start().await.map_err(Into::into)
    }

    pub(crate) async fn stop_component(&self, id: &ComponentId, kind: &str) -> anyhow::Result<()> {
        let control = self.control()?;
        let kind = match kind {
            "source" => "source",
            "query" => "query",
            "reaction" => "reaction",
            _ => anyhow::bail!("unsupported component kind {kind}"),
        };
        let publication = control.registry_snapshot();
        let observed = self.component_observation_at(&publication, id, kind)?;
        if kind == "query" {
            return native_query::stop_query(&control, &id.clone(), None).await;
        }
        ensure_stoppable(kind, id, observed)?;
        let handle = control.component_handle_by_id(&id.clone())?;
        anyhow::ensure!(
            handle.generation() == observed.generation,
            GraphError::StaleGeneration
        );
        handle.stop().await.map_err(Into::into)
    }
    pub(crate) async fn remove_component(
        &self,
        id: &ComponentId,
        kind: &str,
        cleanup: bool,
    ) -> anyhow::Result<()> {
        self.remove_owned(id, kind, cleanup || kind == "query")
            .await
    }

    pub(crate) async fn update_query(
        self: &Arc<Self>,
        id: &ComponentId,
        config: QueryConfig,
    ) -> anyhow::Result<()> {
        self.update_owned_query(id, config).await
    }
    /// Start every declared query whose lifecycle policy requests auto start.
    pub(crate) async fn start_queries(self: &Arc<Self>) -> anyhow::Result<()> {
        let publication = self.control()?.registry_snapshot();
        let mut failures = Vec::new();
        {
            for id in self.query_declarations_at(&publication)?.keys() {
                let observed = &publication.observed.components[id];
                if publication.desired.lifecycle_policies[id].auto_start && !is_active(observed) {
                    if let Err(error) =
                        native_query::start_query(&self.control()?, id, Some(observed.generation))
                            .await
                    {
                        let observed = self.control()?.observed();
                        let waiting = error
                            .chain()
                            .find_map(|cause| match cause.downcast_ref::<LifecycleReportError>() {
                                Some(LifecycleReportError::Start(report))
                                    if report.components.contains_key(id) =>
                                {
                                    Some(report)
                                }
                                _ => None,
                            })
                            .is_some_and(|report| {
                                report.components.keys().all(|member| {
                                    observed
                                        .components
                                        .get(member)
                                        .is_some_and(|node| node.failure.is_none())
                                }) && accept_waiting_start(report.clone(), &observed).is_ok()
                            });
                        if !waiting {
                            failures.push(error.context(format!("query {id}")));
                        }
                    }
                }
            }
        }
        if !failures.is_empty() {
            return Err(
                crate::error::OperationFailures::new("query startup failed", failures).into(),
            );
        }
        Ok(())
    }
    /// Components outside the declared queries' owned groups.
    fn graph_component_ids(
        &self,
        publication: &GraphRegistrySnapshot,
    ) -> anyhow::Result<Vec<ComponentId>> {
        let mut declared = BTreeSet::new();
        for id in self.query_declarations_at(publication)?.keys() {
            declared.extend(native_query::query_members(publication, id).into_keys());
        }
        Ok(publication
            .desired
            .nodes
            .iter()
            .map(|node| node.descriptor.id())
            .filter(|id| !declared.contains(*id))
            .cloned()
            .collect())
    }
    pub(crate) async fn start_native_components(&self, managed: bool) -> anyhow::Result<()> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let desired = &publication.desired;
        let selected: Vec<_> = self
            .graph_component_ids(&publication)?
            .into_iter()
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
            let initial = handle.observed()?;
            if initial.realization == RealizationState::CreationFailed && initial.failure.is_none()
            {
                if managed {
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
                            || !matches!(
                                node.realization,
                                RealizationState::Pending | RealizationState::Creating
                            )
                    })
                }) => result.map(|_| ()).map_err(anyhow::Error::from),
                result = handle.wait_created() => result.map_err(anyhow::Error::from),
            };
            if let Err(error) = settled {
                failures.push(error.context(id.to_string()));
                continue;
            }
            let observed = match handle.observed() {
                Ok(observed) => observed,
                Err(error) => {
                    failures.push(anyhow::Error::new(error).context(id.to_string()));
                    continue;
                }
            };
            if let Some(failure) = observed.failure {
                failures.push(
                    anyhow::Error::new(GraphError::Reported {
                        cause: failure.cause,
                    })
                    .context(id.to_string()),
                );
            } else if observed.realization == RealizationState::Created
                || !observed.waiting_for.is_empty()
            {
                ready.push(handle);
            } else {
                failures.push(anyhow::anyhow!(
                    "{id}: creation is {:?}",
                    observed.realization
                ));
            }
        }
        if !ready.is_empty() {
            for handle in &ready {
                handle.observed()?;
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
            return Err(crate::error::OperationFailures::new(
                "native component startup failed",
                failures,
            )
            .into());
        }
        Ok(())
    }
    pub(crate) async fn stop_all(&self) -> anyhow::Result<()> {
        let mut failures = Vec::new();
        let control = self.control()?;
        let publication = control.registry_snapshot();
        match self.graph_component_ids(&publication) {
            Ok(native) if native.is_empty() => {}
            Ok(native) => match control
                .stop_members(
                    native
                        .into_iter()
                        .map(|id| {
                            let generation = publication.observed.components[&id].generation;
                            (id, generation)
                        })
                        .collect(),
                )
                .await
            {
                Ok(report) if report.summary == OperationSummary::Completed => {}
                Ok(report) => failures.push(super::v1::LifecycleReportError::Stop(report).into()),
                Err(error) => failures.push(anyhow::Error::new(error)),
            },
            Err(error) => failures.push(error.context("listing native components")),
        }
        // Declared queries are listed afresh so the sweep sees the
        // configuration as it is when it reaches them.
        let current = control.registry_snapshot();
        for id in self.query_declarations_at(&current)?.keys() {
            if native_query::query_needs_stop(&current, id) {
                if let Err(error) = native_query::stop_query(&control, id, None).await {
                    failures.push(error);
                }
            }
        }
        if !failures.is_empty() {
            return Err(
                crate::error::OperationFailures::new("native stop failed", failures).into(),
            );
        }
        Ok(())
    }
    /// Stop every component of one public kind like an instance stop does,
    /// including a failed component, so the sweep releases what it retains
    /// and acknowledges the failure.
    pub(crate) async fn stop_kind(&self, kind: &str) -> anyhow::Result<()> {
        let mut failures = Vec::new();
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let mut components: BTreeSet<_> = publication
            .desired
            .nodes
            .iter()
            .filter(|node| Self::public_component_kind(&publication.desired, node) == Some(kind))
            .map(|node| node.descriptor.id().clone())
            .collect();
        if kind == "query" {
            components.extend(self.query_declarations_at(&publication)?.into_keys());
            for id in &components {
                if native_query::query_needs_stop(&publication, id) {
                    if let Err(error) = native_query::stop_query(&control, id, None).await {
                        failures.push(error);
                    }
                }
            }
        } else {
            let members: BTreeMap<_, _> = components
                .into_iter()
                .filter_map(|id| {
                    let observed = publication.observed.components.get(&id)?;
                    needs_stop(observed).then_some((id, observed.generation))
                })
                .collect();
            if !members.is_empty() {
                match control.stop_members(members).await {
                    Ok(report) if report.summary == OperationSummary::Completed => {}
                    Ok(report) => {
                        failures.push(super::v1::LifecycleReportError::Stop(report).into())
                    }
                    Err(error) => failures.push(anyhow::Error::new(error)),
                }
            }
        }
        if !failures.is_empty() {
            return Err(crate::error::OperationFailures::new(
                format!("stopping {kind} components failed"),
                failures,
            )
            .into());
        }
        Ok(())
    }
    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.parent.get() {
            parent.shutdown().await?;
        }
        Ok(())
    }

    pub(crate) async fn shutdown_completion(&self) -> crate::ShutdownCompletion {
        match self.parent.get() {
            Some(parent) => parent.shutdown_completion().await,
            None => crate::ShutdownCompletion::Complete,
        }
    }

    pub(crate) async fn query(
        self: &Arc<Self>,
        id: &ComponentId,
    ) -> anyhow::Result<Arc<NativeQuery>> {
        let control = self.control()?;
        let publication = control.registry_snapshot();
        let config = self.native_query_configuration_at(&publication, id)?;
        let handle = control.component_handle_by_id(&id.clone())?;
        anyhow::ensure!(
            publication.observed.components[handle.id()].generation == handle.generation(),
            GraphError::StaleGeneration
        );
        Ok(Arc::new(NativeQuery {
            config,
            handle,
            control,
            owner: Arc::downgrade(self),
        }))
    }
    pub(crate) async fn query_instance(
        self: &Arc<Self>,
        id: &ComponentId,
    ) -> anyhow::Result<Arc<dyn QueryTrait>> {
        Ok(self.query(id).await?)
    }
    pub(crate) fn query_progress_metrics(
        &self,
    ) -> anyhow::Result<Vec<crate::metrics::QueryProgressMetricsSnapshot>> {
        let control = self.control()?;
        anyhow::ensure!(
            !matches!(
                control.state(),
                GraphState::Cancelled
                    | GraphState::Completed
                    | GraphState::Failed
                    | GraphState::CleanupRequired
            ),
            "query progress is unavailable while the graph is {:?}",
            control.state()
        );
        let publication = control.registry_snapshot();
        let mut snapshots = Vec::new();
        for (id, component) in &publication.observed.components {
            if component.failure.is_some()
                || !component.started
                || !matches!(
                    component.lifecycle,
                    ComponentLifecycle::Running | ComponentLifecycle::Quiesced
                )
            {
                continue;
            }
            if let Some(api) = publication.query_api(id) {
                if let Some(snapshot) = api.progress_metrics(component)? {
                    snapshots.push((id, snapshot));
                }
            }
        }
        let current = control.registry_snapshot();
        Ok(snapshots
            .into_iter()
            .filter(|(id, snapshot)| {
                current
                    .observed
                    .components
                    .get(*id)
                    .is_some_and(|component| {
                        component.generation.0 == snapshot.component_generation
                            && component.operation.0 == snapshot.component_operation
                            && component.failure.is_none()
                            && component.started
                            && matches!(
                                component.lifecycle,
                                ComponentLifecycle::Running | ComponentLifecycle::Quiesced
                            )
                    })
            })
            .map(|(_, snapshot)| snapshot)
            .collect())
    }
    pub(crate) async fn graph_schema(&self) -> anyhow::Result<crate::schema::GraphSchema> {
        let publication = self.source_schema_publication(None).await?;
        let sources: Vec<_> = publication
            .desired
            .nodes
            .iter()
            .filter(|node| {
                Self::public_component_kind(&publication.desired, node) == Some("source")
            })
            .map(|node| node.descriptor.id())
            .collect();
        let mut schema = crate::schema::GraphSchema::default();
        for id in &sources {
            if let Some(source_schema) = self
                .source_schema_at(&publication, id)
                .await?
                .filter(|schema| !schema.is_empty())
            {
                schema.merge_source_schema(id, &source_schema);
            } else {
                schema.record_source_without_schema(id);
            }
        }
        for query in self.query_configurations_at(&publication)? {
            let labels = crate::queries::LabelExtractor::extract_labels(
                &query.query,
                &query.query_language,
            )?;
            schema.mark_queried_nodes(labels.node_labels.iter().map(String::as_str), &query.id);
            schema.mark_queried_relations(
                labels.relation_labels.iter().map(String::as_str),
                &query.id,
            );
        }
        for id in sources {
            self.ensure_source_schema_current(&publication, id)?;
        }
        Ok(schema)
    }
}
