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

use crate::error::OperationSubject;
use crate::graph::{ComponentBatch, GraphInfo};
use crate::{ComponentId, ComponentName, DrasiError, DrasiLib, Result};

/// Descriptive user configuration, excluding generated ordinary-query infrastructure.
/// The existing source/query/reaction representation is retained under `instance`.
/// Captured object properties do not imply reconstructibility. Factory
/// definitions and resource recipes can be checked and exported separately with
/// [`crate::graph::GraphConfigurationSnapshot::reconstructible_topology`].
/// Configurations may contain secrets and must be stored as privileged data.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceConfigurationSnapshot {
    pub version: u32,
    pub instance: crate::ConfigurationSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_components: Option<crate::graph::GraphConfigurationSnapshot>,
}

impl DrasiLib {
    /// Resolve a current name without interpreting UUID-shaped names as IDs.
    pub fn component_by_name(&self, name: &ComponentName) -> Result<crate::graph::ComponentHandle> {
        let handle = self
            .graph_control()?
            .component_handle_by_name(name)
            .map_err(anyhow::Error::from)?;
        let current = self.graph_runtime.component_handle(handle.id())?;
        if current.generation() != handle.generation() {
            return Err(DrasiError::from(anyhow::Error::from(
                crate::graph::GraphError::StaleGeneration,
            )));
        }
        self.graph_runtime
            .public_handle(current)
            .map_err(Into::into)
    }

    /// Rename graph-owned metadata through the configuration owner without changing identity.
    pub async fn rename_component_by_id(
        &self,
        id: &ComponentId,
        name: ComponentName,
    ) -> Result<()> {
        self.graph_runtime
            .rename_owned(id.clone(), name)
            .await
            .map_err(Into::into)
    }

    /// Accept one factory definition, then construct it with its assigned UUID.
    pub async fn create_component(
        &self,
        definition: crate::management::ComponentDefinition,
    ) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
        let owner = self
            .management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?;
        let receipt = owner
            .accept_auto(crate::management::AuthoringOperation::Definitions(
                crate::management::ConfigurationRequest::adding([
                    crate::management::NewComponentDefinition::Component(definition),
                ]),
            ))
            .await?;
        let id = receipt
            .creation
            .as_ref()
            .and_then(|creation| creation.components.first())
            .ok_or_else(|| DrasiError::invalid_state("accepted component has no assignment"))?
            .id
            .clone();
        owner.wait_declared(&id).await?;
        self.component_by_id(&id)
    }

    /// Accept factory declarations with scoped UUID allocation. The callback
    /// prepares metadata only; eager component objects are rejected.
    pub async fn create_components(
        &self,
        construct: impl FnOnce(&mut crate::graph::ComponentIds) -> crate::graph::GraphResult<ComponentBatch>
            + Send
            + 'static,
    ) -> Result<crate::management::AcceptanceReceipt> {
        self.state_guard.require_initialized()?;
        self.management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?
            .accept_auto(crate::management::AuthoringOperation::Scoped(Box::new(
                construct,
            )))
            .await
            .map_err(Into::into)
    }

    /// Snapshot declared query and graph component configuration without pausing
    /// processing. Concurrent reconfiguration is detected and retried; status
    /// updates do not invalidate the captured configuration. Unresolved
    /// configuration changes report an error rather than returning mixed state.
    pub async fn snapshot_graph_configuration(&self) -> Result<InstanceConfigurationSnapshot> {
        use crate::graph::GraphSelection;
        use std::collections::BTreeSet;

        self.state_guard.require_initialized()?;
        let control = self.graph_control()?;
        for _ in 0..3 {
            let root = control.registry_snapshot();
            let instance = match self.graph_runtime.configuration_snapshot_at(&root).await {
                Ok(instance) => instance,
                Err(error) if !root.same_configuration_as(&control.registry_snapshot()) => {
                    log::debug!(
                        "Retrying instance configuration after concurrent change: {error:#}"
                    );
                    continue;
                }
                Err(error) => return Err(DrasiError::from(error)),
            };
            let mut query_members = BTreeSet::new();
            for id in self.graph_runtime.query_declarations_at(&root)?.keys() {
                query_members.extend(
                    crate::graph::runtime::graph_query::query_members(&root, id).into_keys(),
                );
            }
            let declared: BTreeSet<_> = instance
                .sources
                .iter()
                .map(|source| source.id.as_str())
                .chain(instance.queries.iter().map(|query| query.id.as_str()))
                .chain(
                    instance
                        .reactions
                        .iter()
                        .map(|reaction| reaction.id.as_str()),
                )
                .chain(query_members.iter().map(|id| id.as_str()))
                .collect();
            let graph_ids: BTreeSet<_> = root
                .desired
                .nodes
                .iter()
                .map(|node| node.descriptor.id())
                .filter(|id| !declared.contains(id.as_str()))
                .cloned()
                .collect();
            let infrastructure = self
                .graph_runtime
                .infrastructure_resources(&root, &declared)?;
            let graph_resources: Vec<_> = root
                .desired
                .resources
                .keys()
                .filter(|id| !infrastructure.contains(*id))
                .cloned()
                .collect();
            let graph_components = if graph_ids.is_empty() && graph_resources.is_empty() {
                None
            } else {
                let mut snapshot = root.configuration_snapshot().map_err(anyhow::Error::from)?;
                let mut graph_resources: BTreeSet<_> = graph_resources.into_iter().collect();
                snapshot
                    .topology
                    .include_resource_dependencies(&mut graph_resources);
                snapshot.topology = root
                    .desired
                    .select(GraphSelection::Exact(graph_ids.iter().cloned().collect()))
                    .map_err(anyhow::Error::from)?;
                for id in graph_resources {
                    if !snapshot
                        .topology
                        .resources
                        .iter()
                        .any(|resource| resource.id == id)
                    {
                        snapshot
                            .topology
                            .resources
                            .push(root.desired.resources[&id].clone());
                    }
                    if let Some(recipe) = root.desired.resource_configurations.get(&id) {
                        snapshot
                            .topology
                            .resource_configurations
                            .insert(id.clone(), recipe.clone());
                    }
                    if let Some(dependencies) = root.desired.resource_dependencies.get(&id) {
                        snapshot
                            .topology
                            .resource_dependencies
                            .insert(id, dependencies.clone());
                    }
                }
                snapshot
                    .configurations
                    .retain(|id, _| graph_ids.contains(id));
                Some(snapshot)
            };
            if !root.same_configuration_as(&control.registry_snapshot()) {
                continue;
            }
            return Ok(InstanceConfigurationSnapshot {
                version: 2,
                instance,
                graph_components,
            });
        }
        Err(DrasiError::invalid_state(
            "instance configuration changed during snapshot; retry after reconfiguration completes",
        ))
    }

    /// Access the instance controller for explicit port connections and inspection.
    pub fn graph_control(&self) -> Result<crate::graph::GraphControl> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .public_control()
            .map_err(DrasiError::from)
    }

    /// Generic discovery and reading of the optional snapshot/replay providers
    /// that source, query and transformer outputs actually registered.
    pub fn output_catalogue(&self) -> Result<crate::graph::OutputCatalogue> {
        Ok(crate::graph::OutputCatalogue::new(self.graph_control()?))
    }

    pub fn component_by_id(&self, id: &ComponentId) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .component_handle(id)
            .and_then(|handle| self.graph_runtime.public_handle(handle))
            .map_err(|error| {
                DrasiError::operation_failed(
                    "component",
                    OperationSubject::Id(id.clone()),
                    "get",
                    error.to_string(),
                )
                .with_cause(error)
            })
    }

    /// Inspect the instance's single ComputationGraph and host-known shared
    /// dependencies from one coherent publication. Private plugin internals
    /// are not inferred.
    pub async fn inspect_inventory(&self) -> Result<crate::graph::GraphInventory> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .inventory()
            .await
            .map_err(DrasiError::from)
    }

    /// Inspect a query's internal graph, including its concrete index,
    /// bootstrap and pipe resources. An unrealized query exposes its parent
    /// declaration so its construction failure remains inspectable.
    pub async fn inspect_query_graph_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<crate::graph::GraphInspector> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .query_inspector(id)
            .await
            .map_err(|error| {
                DrasiError::operation_failed(
                    "query",
                    OperationSubject::Id(id.clone()),
                    "inspect_query_graph",
                    error.to_string(),
                )
                .with_cause(error)
            })
    }

    pub async fn inspect_query_graph_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<crate::graph::GraphInspector> {
        let id = self.resolve_component_name(name, "query")?;
        self.inspect_query_graph_by_id(&id).await
    }

    /// Add an owned component or factory declaration using the same node-first
    /// controller used by ordinary source, query and reaction additions.
    pub async fn add_component(
        &self,
        addition: crate::graph::ComponentAddition,
    ) -> Result<crate::graph::ComponentHandle> {
        let id = addition.definition.descriptor.id().clone();
        let mut definition = crate::management::DesiredInstance::default().topology;
        definition.components.push(addition.definition);
        definition.resources = addition.resources;
        self.add_components(ComponentBatch {
            definition,
            bindings: addition.bindings,
        })
        .await?;
        let owner = self
            .management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?;
        owner.wait_declared(&id).await?;
        self.component_by_id(&id)
    }

    pub async fn add_transformer_with_handle(
        &self,
        name: crate::graph::ComponentName,
        transformer: impl crate::graph::Transformer + 'static,
    ) -> Result<crate::graph::ComponentHandle> {
        self.add_component(crate::graph::ComponentAddition::new(
            name,
            crate::graph::ConstructedComponent::transformer(Box::new(transformer)),
        ))
        .await
    }

    pub async fn add_transformer(
        &self,
        name: crate::graph::ComponentName,
        transformer: impl crate::graph::Transformer + 'static,
    ) -> Result<()> {
        self.add_transformer_with_handle(name, transformer).await?;
        Ok(())
    }

    /// Register the query plugin used by subsequent ordinary query declarations.
    /// The selected implementation cannot be replaced underneath existing queries.
    pub fn register_query_factory(
        &self,
        factory: std::sync::Arc<dyn crate::graph::ComponentFactory>,
    ) -> Result<()> {
        if self.is_shutdown.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DrasiError::invalid_state(
                "cannot register a query factory after shutdown",
            ));
        }
        self.graph_runtime
            .register_query_factory(factory)
            .map_err(|error| DrasiError::invalid_config(error.to_string()).with_cause(error))
    }

    pub fn query_factory_implementation(&self) -> Option<crate::graph::ImplementationIdentity> {
        self.graph_runtime
            .query_factory()
            .map(|factory| factory.descriptor().implementation.clone())
    }

    pub fn pipeline(&self) -> Result<crate::graph::PipelineBuilder> {
        self.state_guard.require_initialized()?;
        crate::graph::PipelineBuilder::new(
            crate::graph::instance::components::INSTANCE_GRAPH_ID,
            std::sync::Arc::from(self.config.id.as_str()),
            self.middleware_registry.clone(),
            self.config.index_providers.clone(),
            self.config.default_recovery_policy.unwrap_or_default(),
            self.config.global_priority_queue_capacity.unwrap_or(10_000),
            self.config.global_dispatch_buffer_capacity.unwrap_or(1_000),
        )
        .map(|builder| match self.graph_runtime.query_factory() {
            Some(factory) => builder.query_factory(factory),
            None => builder,
        })
        .map_err(|error| DrasiError::invalid_config(error.to_string()).with_cause(error))
    }
    pub(crate) async fn start_parallel_components(&self) -> anyhow::Result<()> {
        let runtime = &self.graph_runtime;
        let mut failures = Vec::new();
        if let Err(error) = runtime.start_queries().await {
            failures.push(error.context("queries"));
            return Err(crate::error::OperationFailures::new(
                "instance startup had failures",
                failures,
            )
            .into());
        }
        if let Err(error) = runtime
            .start_graph_components(self.management.get().is_some())
            .await
        {
            failures.push(error.context("components"));
        }
        if self.is_shutdown.load(std::sync::atomic::Ordering::Acquire) {
            failures.push(
                anyhow::Error::new(crate::graph::GraphError::Cancelled)
                    .context("instance shutdown interrupted startup"),
            );
        }
        if !failures.is_empty() {
            return Err(crate::error::OperationFailures::new(
                "instance startup had failures",
                failures,
            )
            .into());
        }
        Ok(())
    }
    pub fn inspect_graph(&self) -> Result<crate::graph::GraphInspector> {
        Ok(self.graph_control()?.inspector())
    }
    /// Read and subscribe to the instance's component log registry.
    ///
    /// Pass the component's [`crate::graph::ComponentSemanticKind`], or a
    /// [`crate::graph::ComponentRole`] whose kind it is. A kind other than the
    /// component's is rejected.
    pub async fn subscribe_component_logs_by_id(
        &self,
        semantic_kind: impl Into<crate::graph::ComponentSemanticKind>,
        component_id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.component_by_id(component_id)?;
        let publication = self.graph_control()?.registry_snapshot();
        let key = self
            .graph_runtime
            .component_log_key(&publication, component_id)?;
        let requested = semantic_kind.into();
        if requested != key.semantic_kind {
            return Err(DrasiError::invalid_config(format!(
                "component '{component_id}' logs use '{}', not '{}'",
                key.semantic_kind.as_str(),
                requested.as_str()
            )));
        }
        Ok(self.log_registry.subscribe_by_key(&key).await)
    }

    pub async fn subscribe_component_logs_by_name(
        &self,
        semantic_kind: impl Into<crate::graph::ComponentSemanticKind>,
        name: &ComponentName,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        let id = self.resolve_any_component_name(name)?;
        self.subscribe_component_logs_by_id(semantic_kind, &id)
            .await
    }
    pub async fn graph_info(&self) -> Result<GraphInfo> {
        self.state_guard.require_initialized()?;
        Ok(self.instance_graph.get().await?.info())
    }

    /// Add a batch to the instance graph, retaining failed declarations and
    /// exposing construction and activation outcomes in the returned report.
    pub async fn add_components(
        &self,
        batch: ComponentBatch,
    ) -> Result<crate::management::AcceptanceReceipt> {
        self.state_guard.require_initialized()?;
        self.management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?
            .accept_auto(crate::management::AuthoringOperation::Provided(batch))
            .await
            .map_err(Into::into)
    }
}
