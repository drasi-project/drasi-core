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

use super::*;
use crate::{
    component_events::ComponentEvent,
    config::{ContinuousModelRuntime, ReactionRuntime, SourceRuntime},
    observability::{ComponentLogKey, LogMessage},
};

#[cfg(test)]
pub(super) struct SourceSchemaCaptureTest {
    pub component: ComponentId,
    pub release: Arc<tokio::sync::Notify>,
    pub observations: Arc<std::sync::Mutex<Vec<SourceSchemaCaptureObservation>>>,
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(super) struct SourceSchemaCaptureObservation {
    pub stage: &'static str,
    pub captured: Option<ObservedComponent>,
    pub current: Option<ObservedComponent>,
    pub captured_reader: std::result::Result<bool, String>,
    pub current_reader: std::result::Result<bool, String>,
}

impl Runtime {
    #[cfg(test)]
    fn record_source_schema_capture_test(
        &self,
        stage: &'static str,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) {
        let test = self
            .source_schema_capture_test
            .lock()
            .expect("source schema test hook lock")
            .clone();
        let Some(test) = test.filter(|test| &test.component == id) else {
            return;
        };
        let current = self.control().map(|control| control.registry_snapshot());
        let (current, current_reader) = match current {
            Ok(current) => (
                current.observed.components.get(id).cloned(),
                current
                    .source_schema_reader(id)
                    .map(|reader| reader.is_some())
                    .map_err(|error| format!("{error:?}")),
            ),
            Err(error) => (None, Err(format!("{error:#}"))),
        };
        test.observations
            .lock()
            .expect("source schema test observation lock")
            .push(SourceSchemaCaptureObservation {
                stage,
                captured: publication.observed.components.get(id).cloned(),
                current,
                captured_reader: publication
                    .source_schema_reader(id)
                    .map(|reader| reader.is_some())
                    .map_err(|error| format!("{error:?}")),
                current_reader,
            });
    }

    #[cfg(test)]
    async fn pause_source_schema_capture_test(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) {
        let test = self
            .source_schema_capture_test
            .lock()
            .expect("source schema test hook lock")
            .clone();
        if let Some(test) = test.filter(|test| &test.component == id) {
            self.record_source_schema_capture_test("fresh-capture", publication, id);
            test.release.notified().await;
        }
    }

    pub(crate) async fn query_inspector(&self, id: &ComponentId) -> anyhow::Result<GraphInspector> {
        let publication = self.control()?.registry_snapshot();
        self.query_observation_at(&publication, id)?;
        self.inspector()
    }

    pub(super) fn is_query_node(node: &NodeSnapshot) -> bool {
        node.descriptor
            .semantic_kind()
            .unwrap_or_else(|| node.role.into())
            == ComponentSemanticKind::ContinuousQuery
    }

    /// The queries that feed `id` directly through graph data edges.
    fn query_dependencies_at(
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> BTreeSet<ComponentId> {
        publication
            .desired
            .data_dependencies(id)
            .into_iter()
            .filter(|dependency| {
                publication
                    .desired
                    .nodes
                    .iter()
                    .any(|node| node.descriptor.id() == dependency && Self::is_query_node(node))
            })
            .collect()
    }

    /// The kind DrasiLib's source, continuous-model and reaction APIs report
    /// for a node; `None` for components those APIs do not expose.
    pub(crate) fn public_semantic_kind(
        snapshot: &GraphSnapshot,
        node: &NodeSnapshot,
    ) -> Option<ComponentSemanticKind> {
        let kind = ComponentSemanticKind::for_component(node.role, &node.descriptor);
        if node.descriptor.semantic_kind().is_none() {
            if let Some(spec) = snapshot.specifications.get(node.descriptor.id()) {
                // A query's own scheduled source is part of the query, not
                // a component of its own.
                if spec.implementation.name.as_ref()
                    == crate::graph::query::scheduling::LIB_QUERY_SCHEDULED_SOURCE
                {
                    return None;
                }
            }
        }
        matches!(
            kind,
            ComponentSemanticKind::Source
                | ComponentSemanticKind::ContinuousModel
                | ComponentSemanticKind::ContinuousQuery
                | ComponentSemanticKind::Reaction
        )
        .then_some(kind)
    }

    /// The DrasiLib API collection of a public kind: `source`,
    /// `continuousModel` (every continuous model, Continuous Queries
    /// included) or `reaction`.
    pub(crate) fn public_collection(kind: ComponentSemanticKind) -> &'static str {
        match kind {
            ComponentSemanticKind::ContinuousQuery => {
                ComponentSemanticKind::ContinuousModel.as_str()
            }
            kind => kind.as_str(),
        }
    }

    /// The collection of [`Self::public_semantic_kind`].
    pub(crate) fn public_component_kind(
        snapshot: &GraphSnapshot,
        node: &NodeSnapshot,
    ) -> Option<&'static str> {
        Self::public_semantic_kind(snapshot, node).map(Self::public_collection)
    }

    /// Whether `id` is a Continuous Query of the current desired graph.
    pub(super) fn is_query_at(publication: &GraphRegistrySnapshot, id: &ComponentId) -> bool {
        publication
            .desired
            .nodes
            .iter()
            .any(|node| node.descriptor.id() == id && Self::is_query_node(node))
    }

    pub(super) fn component_observation_at<'a>(
        &self,
        publication: &'a GraphRegistrySnapshot,
        id: &ComponentId,
        kind: &'static str,
    ) -> anyhow::Result<&'a ObservedComponent> {
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| {
                node.descriptor.id() == id
                    && Self::public_component_kind(&publication.desired, node) == Some(kind)
            })
            .ok_or_else(|| crate::error::ComponentNotFoundError::new(kind, id.clone()))?;
        publication
            .observed
            .components
            .get(node.descriptor.id())
            .ok_or_else(|| anyhow::anyhow!("{kind} '{id}' has no graph observation"))
    }

    fn graph_component_properties(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
        kind: &'static str,
    ) -> anyhow::Result<(String, HashMap<String, serde_json::Value>)> {
        self.component_observation_at(publication, id, kind)?;
        let component = id.clone();
        let configuration = publication
            .component_configuration(&component)
            .ok_or_else(|| anyhow::anyhow!("{kind} '{id}' has no published configuration"))?;
        let declared = |values: &BTreeMap<Arc<str>, ConfigurationValue>| {
            values.iter().map(|(name, value)| match value.literal() {
                Some(value) => Ok((name.to_string(), value)),
                None => anyhow::bail!("{kind} '{id}' configuration references have not been resolved; use the graph configuration export"),
            }).collect::<anyhow::Result<HashMap<_, _>>>()
        };
        let properties = match configuration {
            CapturedComponentConfiguration::Available { values } => {
                serde_json::from_value(values.clone())?
            }
            CapturedComponentConfiguration::Declared { values } => declared(values)?,
            CapturedComponentConfiguration::Unavailable { reason } => {
                let specification = publication
                    .desired
                    .specifications
                    .get(&component)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "{kind} '{id}' exists, but its configuration is unavailable: {reason}"
                        )
                    })?;
                declared(&specification.configuration)?
            }
        };
        let implementation = publication
            .desired
            .specifications
            .get(&component)
            .map(|spec| spec.implementation.name.to_string())
            .or_else(|| {
                publication
                    .desired
                    .nodes
                    .iter()
                    .find(|node| node.descriptor.id() == &component)
                    .and_then(|node| node.descriptor.plugin_identity())
                    .map(|plugin| plugin.id.to_string())
            })
            .unwrap_or_else(|| "plugin".into());
        Ok((implementation, properties))
    }

    pub(super) fn graph_query_configuration_at(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<QueryConfig> {
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == id && Self::is_query_node(node))
            .ok_or_else(|| {
                crate::error::ComponentNotFoundError::new("continuousModel", id.clone())
            })?;
        let component = node.descriptor.id();
        let mut config = if let Some(ConfigurationValue::Literal(value)) = publication
            .desired
            .specifications
            .get(component)
            .and_then(|spec| {
                spec.configuration
                    .get(crate::graph::QUERY_DECLARATION_FIELD)
            }) {
            serde_json::from_value(value.clone())?
        } else if let Some(config) = publication
            .desired
            .specifications
            .get(component)
            .and_then(|spec| publication.authored_query_configuration(spec))
        {
            config?.into_assigned(
                node.name.clone(),
                publication.desired.lifecycle_policies[component].auto_start,
            )
        } else if let Some(api) = publication.query_api(component) {
            api.config.clone().into_assigned(
                node.name.clone(),
                publication.desired.lifecycle_policies[component].auto_start,
            )
        } else {
            anyhow::bail!("Query '{id}' exists but does not expose its query configuration in its current construction state");
        };
        anyhow::ensure!(
            &config.id == id,
            "query configuration identity does not match its graph node"
        );
        config.auto_start = publication.desired.lifecycle_policies[component].auto_start;
        config.name = node.name.clone();
        Ok(config)
    }

    pub(super) fn query_observation_at<'a>(
        &self,
        publication: &'a GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<&'a ObservedComponent> {
        self.component_observation_at(publication, id, "continuousModel")
    }

    pub(crate) async fn component_events(&self, id: &ComponentId) -> Vec<ComponentEvent> {
        self.events.component(id)
    }

    pub(crate) async fn events(&self, kind: Option<ComponentSemanticKind>) -> Vec<ComponentEvent> {
        self.events
            .all()
            .into_iter()
            .filter(|event| {
                matches!(
                    event.semantic_kind,
                    ComponentSemanticKind::Source
                        | ComponentSemanticKind::ContinuousModel
                        | ComponentSemanticKind::ContinuousQuery
                        | ComponentSemanticKind::Reaction
                ) && kind.as_ref().is_none_or(|kind| {
                    Self::public_collection(*kind) == Self::public_collection(event.semantic_kind)
                })
            })
            .collect()
    }

    pub(crate) async fn inventory(&self) -> anyhow::Result<GraphInventory> {
        let publication = self.control()?.registry_snapshot();
        let root = GraphScope::root(publication.desired.id.clone());
        let mut inventory = GraphInventory::new(self.config.id.as_str());
        inventory.insert(
            root.clone(),
            None,
            GraphTopology::new(&publication.desired, &publication.observed),
        )?;
        for id in self.query_declarations_at(&publication)?.into_keys() {
            if let Some(providers) = publication.desired.specifications[&id]
                .dependencies
                .get("backend")
            {
                for provider in providers {
                    inventory.links.insert(ScopedGraphEntityLink {
                        from: root.entity(GraphEntityId::Resource(
                            PipelineBuilder::index_resource_id(&id)?,
                        )),
                        to: root.entity(GraphEntityId::Resource(provider.clone())),
                        kind: GraphEntityLinkKind::UsesResource,
                    });
                }
            }
        }
        Ok(inventory)
    }

    pub(crate) async fn list_components(
        &self,
        kind: &str,
    ) -> anyhow::Result<Vec<crate::config::ComponentListEntry>> {
        let publication = self.control()?.registry_snapshot();
        let mut components: Vec<_> = publication
            .desired
            .nodes
            .iter()
            .filter(|node| Self::public_component_kind(&publication.desired, node) == Some(kind))
            .map(|node| {
                let id = node.descriptor.id();
                let state = publication
                    .observed
                    .components
                    .get(node.descriptor.id())
                    .ok_or_else(|| anyhow::anyhow!("{kind} '{id}' has no graph observation"))?;
                Ok(crate::config::ComponentListEntry {
                    id: id.clone(),
                    name: node.name.clone(),
                    status: events::observed_status(state, ComponentStatus::Added),
                })
            })
            .collect::<anyhow::Result<_>>()?;
        components.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(components)
    }

    pub(crate) async fn component_status(
        &self,
        id: &ComponentId,
        kind: &'static str,
    ) -> anyhow::Result<ComponentStatus> {
        let publication = self.control()?.registry_snapshot();
        Ok(events::observed_status(
            self.component_observation_at(&publication, id, kind)?,
            ComponentStatus::Added,
        ))
    }

    pub(crate) async fn source_info(&self, id: &ComponentId) -> anyhow::Result<SourceRuntime> {
        let publication = self.control()?.registry_snapshot();
        self.source_info_at(&publication, id)
    }

    /// Whether `id` is a Continuous Query.
    pub(crate) fn is_query(&self, id: &ComponentId) -> anyhow::Result<bool> {
        Ok(Self::is_query_at(&self.control()?.registry_snapshot(), id))
    }

    pub(crate) async fn continuous_model_info(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<ContinuousModelRuntime> {
        let publication = self.control()?.registry_snapshot();
        self.continuous_model_info_at(&publication, id)
    }

    fn continuous_model_info_at(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<ContinuousModelRuntime> {
        let state = self.component_observation_at(publication, id, "continuousModel")?;
        let node = publication
            .desired
            .component_by_id(&id.clone())
            .ok_or(GraphError::StaleGeneration)?;
        let (model_type, properties) =
            self.graph_component_properties(publication, id, "continuousModel")?;
        // A query's own helpers are part of it, not inputs.
        let inputs = publication
            .desired
            .data_dependencies(id)
            .into_iter()
            .filter(|input| {
                publication.desired.nodes.iter().any(|node| {
                    node.descriptor.id() == input
                        && Self::public_semantic_kind(&publication.desired, node).is_some()
                })
            })
            .map(crate::config::ComponentReference::by_id)
            .collect();
        Ok(ContinuousModelRuntime {
            id: id.clone(),
            name: node.name.clone(),
            model_type,
            semantic_kind: ComponentSemanticKind::for_component(node.role, &node.descriptor),
            status: events::observed_status(state, ComponentStatus::Added),
            error_message: state
                .failure
                .as_ref()
                .map(|failure| format!("{:#}", failure.cause))
                .or_else(|| state.waiting_reason()),
            inputs,
            properties,
        })
    }

    /// The snapshot of the continuous model `id`, with a Continuous Query's
    /// configuration in DrasiLib's query form.
    fn continuous_model_snapshot_at(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<crate::config::ContinuousModelSnapshot> {
        let info = self.continuous_model_info_at(publication, id)?;
        let query = if Self::is_query_at(publication, id) {
            Some(self.graph_query_configuration_at(publication, id)?)
        } else {
            None
        };
        Ok(crate::config::ContinuousModelSnapshot {
            id: id.clone(),
            name: info.name,
            model_type: info.model_type,
            semantic_kind: info.semantic_kind,
            status: info.status,
            auto_start: publication.desired.lifecycle_policies[id].auto_start,
            query,
            properties: info.properties,
        })
    }

    pub(crate) async fn reaction_info(&self, id: &ComponentId) -> anyhow::Result<ReactionRuntime> {
        let publication = self.control()?.registry_snapshot();
        self.reaction_info_at(&publication, id)
    }

    fn source_info_at(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<SourceRuntime> {
        let state = self.component_observation_at(publication, id, "source")?;
        let (source_type, properties) =
            self.graph_component_properties(publication, id, "source")?;
        Ok(SourceRuntime {
            id: id.clone(),
            name: publication
                .desired
                .component_by_id(&id.clone())
                .ok_or(GraphError::StaleGeneration)?
                .name
                .clone(),
            source_type,
            properties,
            status: events::observed_status(state, ComponentStatus::Added),
            error_message: state
                .failure
                .as_ref()
                .map(|failure| format!("{:#}", failure.cause))
                .or_else(|| state.waiting_reason()),
        })
    }

    fn reaction_info_at(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<ReactionRuntime> {
        let state = self.component_observation_at(publication, id, "reaction")?;
        let (reaction_type, properties) =
            self.graph_component_properties(publication, id, "reaction")?;
        let queries = Self::query_dependencies_at(publication, id)
            .into_iter()
            .map(crate::config::ComponentReference::by_id)
            .collect();
        Ok(ReactionRuntime {
            id: id.clone(),
            name: publication
                .desired
                .component_by_id(&id.clone())
                .ok_or(GraphError::StaleGeneration)?
                .name
                .clone(),
            reaction_type,
            properties,
            queries,
            status: events::observed_status(state, ComponentStatus::Added),
            error_message: state
                .failure
                .as_ref()
                .map(|failure| format!("{:#}", failure.cause))
                .or_else(|| state.waiting_reason()),
        })
    }

    pub(crate) async fn source_schema(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<Option<crate::schema::SourceSchema>> {
        let publication = self.source_schema_publication(Some(id)).await?;
        #[cfg(test)]
        self.pause_source_schema_capture_test(&publication, id)
            .await;
        self.source_schema_at(&publication, id).await
    }

    pub(super) async fn source_schema_publication(
        &self,
        selected: Option<&ComponentId>,
    ) -> anyhow::Result<Arc<GraphRegistrySnapshot>> {
        let control = self.control()?;
        let mut publications = control.subscribe_registry();
        let mut states = control.subscribe();
        let mut generations = BTreeMap::new();
        let mut settled_operations = BTreeMap::new();
        let mut construction_operations = BTreeMap::new();
        loop {
            let state = *states.borrow_and_update();
            anyhow::ensure!(
                !matches!(
                    state,
                    GraphState::Stopping
                        | GraphState::Completed
                        | GraphState::Cancelled
                        | GraphState::Failed
                        | GraphState::CleanupRequired
                ),
                GraphError::StaleGeneration
            );
            let publication = publications.borrow_and_update().clone();
            for (id, generation) in &generations {
                let current = self
                    .component_observation_at(&publication, id, "source")
                    .map_err(|_| GraphError::StaleGeneration)?;
                anyhow::ensure!(
                    current.generation == *generation,
                    GraphError::StaleGeneration
                );
            }
            let sources: Vec<_> = match selected {
                Some(id) => vec![id.clone()],
                None => publication
                    .desired
                    .nodes
                    .iter()
                    .filter(|node| {
                        Self::public_component_kind(&publication.desired, node) == Some("source")
                    })
                    .map(|node| node.descriptor.id().clone())
                    .collect(),
            };
            let mut pending = false;
            for id in sources {
                let observed = self.component_observation_at(&publication, &id, "source")?;
                generations.entry(id.clone()).or_insert(observed.generation);
                if let Some(failure) = &observed.failure {
                    anyhow::bail!(GraphError::Reported {
                        cause: failure.cause.clone(),
                    });
                }
                anyhow::ensure!(
                    observed.lifecycle != ComponentLifecycle::Stopping,
                    GraphError::StaleGeneration
                );
                if let Some(operation) = settled_operations.get(&id) {
                    anyhow::ensure!(
                        observed.operation == *operation,
                        GraphError::StaleGeneration
                    );
                }
                let admission = publication.source_schema_admission(&id);
                if let Some(operation) = construction_operations.get(&id) {
                    anyhow::ensure!(
                        observed.operation == *operation
                            && admission.is_some_and(|(reservation, _)| {
                                reservation == Some(*operation)
                            }),
                        GraphError::StaleGeneration
                    );
                }
                if observed.realization == RealizationState::CreationFailed {
                    anyhow::bail!(GraphError::CreationStopped { component: id });
                }
                if observed.realization == RealizationState::Pending {
                    anyhow::ensure!(
                        !observed.lifecycle_requested
                            || observed.lifecycle != ComponentLifecycle::Stopped,
                        GraphError::CreationStopped { component: id }
                    );
                    pending = true;
                    continue;
                }
                let Some((reservation, captured)) = admission else {
                    anyhow::bail!(GraphError::Creation {
                        component: id,
                        disposition: FailureDisposition::Retryable,
                        source: anyhow::anyhow!(
                            "source construction admission has not been published"
                        ),
                    });
                };
                if captured && reservation.is_some() {
                    settled_operations
                        .entry(id.clone())
                        .or_insert(observed.operation);
                    continue;
                }
                if observed.realization == RealizationState::Blocked {
                    anyhow::bail!(GraphError::Creation {
                        component: id,
                        disposition: FailureDisposition::Retryable,
                        source: anyhow::anyhow!(
                            "source schema capture is blocked by construction prerequisites: {:?}",
                            observed.waiting_for
                        ),
                    });
                }
                if observed.lifecycle_requested && observed.lifecycle == ComponentLifecycle::Stopped
                {
                    anyhow::bail!(GraphError::CreationStopped { component: id });
                }
                let Some(reservation) = reservation else {
                    anyhow::bail!(GraphError::CreationStopped { component: id });
                };
                anyhow::ensure!(
                    observed.realization == RealizationState::Creating
                        && observed.operation == reservation,
                    GraphError::StaleGeneration
                );
                construction_operations.entry(id).or_insert(reservation);
                pending = true;
            }
            if !pending {
                return Ok(publication);
            }
            tokio::select! {
                changed = publications.changed() => {
                    changed.map_err(|_| GraphError::ControllerClosed)?;
                }
                changed = states.changed() => {
                    changed.map_err(|_| GraphError::ControllerClosed)?;
                }
            }
        }
    }

    pub(super) fn ensure_source_schema_current(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<()> {
        let expected = self.component_observation_at(publication, id, "source")?;
        let control = self.control()?;
        let current = control.registry_snapshot();
        let observed = self
            .component_observation_at(&current, id, "source")
            .map_err(|_| GraphError::StaleGeneration)?;
        #[cfg(test)]
        if observed.generation != expected.generation || observed.operation != expected.operation {
            self.record_source_schema_capture_test("currency-rejected", publication, id);
        }
        anyhow::ensure!(
            observed.generation == expected.generation && observed.operation == expected.operation,
            GraphError::StaleGeneration
        );
        let component = id.clone();
        let reader = publication.source_schema_reader(&component)?;
        let current_reader = current.source_schema_reader(&component)?;
        anyhow::ensure!(
            match (&reader, &current_reader) {
                (Some(reader), Some(current)) => Arc::ptr_eq(reader, current),
                (None, None) => true,
                _ => false,
            },
            GraphError::StaleGeneration
        );
        if reader.is_some() {
            anyhow::ensure!(
                observed.lifecycle != ComponentLifecycle::Stopping
                    && !matches!(
                        control.state(),
                        GraphState::Stopping
                            | GraphState::Completed
                            | GraphState::Cancelled
                            | GraphState::Failed
                            | GraphState::CleanupRequired
                    ),
                GraphError::StaleGeneration
            );
        }
        Ok(())
    }

    pub(super) async fn source_schema_at(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<Option<crate::schema::SourceSchema>> {
        self.component_observation_at(publication, id, "source")?;
        let control = self.control()?;
        let mut publications = control.subscribe_registry();
        if let Some(reader) = publication.source_schema_reader(&id.clone())? {
            let read = reader.describe_schema();
            tokio::pin!(read);
            loop {
                self.ensure_source_schema_current(publication, id)?;
                tokio::select! {
                    result = &mut read => {
                        self.ensure_source_schema_current(publication, id)?;
                        return result;
                    }
                    result = publications.changed() => {
                        result.map_err(|_| GraphError::StaleGeneration)?;
                    }
                }
            }
        }
        #[cfg(test)]
        self.record_source_schema_capture_test("no-reader", publication, id);
        self.ensure_source_schema_current(publication, id)?;
        Ok(None)
    }

    pub(crate) async fn query_configurations(&self) -> anyhow::Result<Vec<QueryConfig>> {
        let publication = self.control()?.registry_snapshot();
        self.query_configurations_at(&publication)
    }

    pub(super) fn query_configurations_at(
        &self,
        publication: &GraphRegistrySnapshot,
    ) -> anyhow::Result<Vec<QueryConfig>> {
        let mut configs: Vec<QueryConfig> = Vec::new();
        for node in publication
            .desired
            .nodes
            .iter()
            .filter(|node| Self::is_query_node(node))
        {
            if !configs
                .iter()
                .any(|config| &config.id == node.descriptor.id())
            {
                configs.push(self.graph_query_configuration_at(publication, node.descriptor.id())?);
            }
        }
        configs.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(configs)
    }

    pub(crate) async fn query_configuration(
        &self,
        id: &ComponentId,
    ) -> anyhow::Result<QueryConfig> {
        let publication = self.control()?.registry_snapshot();
        self.graph_query_configuration_at(&publication, id)
    }

    pub(crate) fn component_log_key(
        &self,
        publication: &GraphRegistrySnapshot,
        id: &ComponentId,
    ) -> anyhow::Result<ComponentLogKey> {
        let node = publication
            .desired
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == id)
            .ok_or_else(|| crate::error::ComponentNotFoundError::new("component", id.clone()))?;
        Ok(ComponentLogKey::new(
            &self.config.id,
            ComponentSemanticKind::declared_or_role(node.role, node.descriptor.semantic_kind()),
            id.clone(),
        ))
    }

    pub(crate) async fn subscribe_logs(
        &self,
        id: &ComponentId,
        kind: &str,
    ) -> anyhow::Result<(
        Vec<LogMessage>,
        tokio::sync::broadcast::Receiver<LogMessage>,
    )> {
        self.component_status(
            id,
            match kind {
                "continuousModel" => "continuousModel",
                "source" => "source",
                "reaction" => "reaction",
                _ => anyhow::bail!("unsupported component kind {kind}"),
            },
        )
        .await?;
        let publication = self.control()?.registry_snapshot();
        let key = self.component_log_key(&publication, id)?;
        Ok(self.logs.subscribe_by_key(&key).await)
    }

    pub(crate) async fn subscribe_events(
        &self,
        id: &ComponentId,
        kind: &str,
    ) -> anyhow::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.component_status(
            id,
            match kind {
                "continuousModel" => "continuousModel",
                "source" => "source",
                "reaction" => "reaction",
                _ => anyhow::bail!("unsupported component kind {kind}"),
            },
        )
        .await?;
        Ok(self.events.subscribe(id))
    }

    /// The snapshot edges of `queries`' graph inputs: a query's inputs feed it
    /// through data edges, not subscriptions, so each producer that is not
    /// one of the query's own helpers feeds it and the query subscribes to it.
    /// Subscribed pairs are reported with the subscriptions.
    fn query_input_edges<'a>(
        publication: &GraphRegistrySnapshot,
        queries: impl IntoIterator<Item = &'a ComponentId>,
    ) -> Vec<crate::component_graph::GraphEdge> {
        use crate::component_graph::{GraphEdge, RelationshipKind};
        let mut inputs = BTreeSet::new();
        for query in queries {
            let helpers = super::graph_query::query_members(publication, query);
            for edge in publication.desired.edges.iter() {
                let producer = &edge.definition.from.component;
                if &edge.definition.to.component == query
                    && !helpers.contains_key(producer)
                    && publication.desired.component_by_id(producer).is_some()
                {
                    inputs.insert((producer.clone(), query.clone()));
                }
            }
        }
        let mut edges = Vec::new();
        for (from, to) in inputs {
            if publication
                .desired
                .subscriptions
                .iter()
                .any(|subscription| subscription == &(from.clone(), to.clone()))
            {
                continue;
            }
            edges.push(GraphEdge {
                from: GraphEntityId::Component(from.clone()),
                to: GraphEntityId::Component(to.clone()),
                relationship: RelationshipKind::Feeds,
            });
            edges.push(GraphEdge {
                from: GraphEntityId::Component(to),
                to: GraphEntityId::Component(from),
                relationship: RelationshipKind::SubscribesTo,
            });
        }
        edges
    }

    pub(crate) async fn configuration_snapshot(
        &self,
    ) -> anyhow::Result<crate::config::snapshot::ConfigurationSnapshot> {
        use crate::component_graph::{GraphEdge, RelationshipKind};
        let publication = self.control()?.registry_snapshot();
        let mut snapshot = self.configuration_snapshot_at(&publication).await?;
        for node in publication.desired.nodes.iter() {
            let id = node.descriptor.id();
            match Self::public_component_kind(&publication.desired, node) {
                Some("source") if !snapshot.sources.iter().any(|source| &source.id == id) => {
                    let info = self.source_info_at(&publication, id)?;
                    snapshot.sources.push(crate::config::SourceSnapshot {
                        id: id.clone(),
                        name: node.name.clone(),
                        source_type: info.source_type,
                        status: info.status,
                        auto_start: publication.desired.lifecycle_policies[node.descriptor.id()]
                            .auto_start,
                        properties: info.properties,
                    });
                    snapshot.edges.extend(super::snapshot::ownership_edges(
                        &self.config.id,
                        &GraphEntityId::Component(id.clone()),
                    ));
                }
                Some("reaction")
                    if !snapshot.reactions.iter().any(|reaction| &reaction.id == id) =>
                {
                    let info = self.reaction_info_at(&publication, id)?;
                    snapshot.reactions.push(crate::config::ReactionSnapshot {
                        id: id.clone(),
                        name: node.name.clone(),
                        reaction_type: info.reaction_type,
                        status: info.status,
                        auto_start: publication.desired.lifecycle_policies[node.descriptor.id()]
                            .auto_start,
                        properties: info.properties,
                        queries: info.queries,
                    });
                    snapshot.edges.extend(super::snapshot::ownership_edges(
                        &self.config.id,
                        &GraphEntityId::Component(id.clone()),
                    ));
                    // A graph reaction reads its queries through data edges; a
                    // subscription between the same pair already has its Feeds edge.
                    for query in Self::query_dependencies_at(&publication, id) {
                        if !publication
                            .desired
                            .subscriptions
                            .iter()
                            .any(|(from, to)| from == &query && to == id)
                        {
                            snapshot.edges.push(GraphEdge {
                                from: GraphEntityId::Component(query.clone()),
                                to: GraphEntityId::Component(id.clone()),
                                relationship: RelationshipKind::Feeds,
                            });
                        }
                        snapshot.edges.push(GraphEdge {
                            from: GraphEntityId::Component(id.clone()),
                            to: GraphEntityId::Component(query),
                            relationship: RelationshipKind::SubscribesTo,
                        });
                    }
                }
                _ => {}
            }
        }
        // Continuous models other than declared queries, such as queries
        // assembled by `pipeline()`, are reported with their inputs too.
        let mut assembled = BTreeSet::new();
        for node in publication.desired.nodes.iter().filter(|node| {
            Self::public_component_kind(&publication.desired, node) == Some("continuousModel")
        }) {
            let id = node.descriptor.id();
            if !snapshot
                .continuous_models
                .iter()
                .any(|model| &model.id == id)
            {
                assembled.insert(id.clone());
                snapshot
                    .continuous_models
                    .push(self.continuous_model_snapshot_at(&publication, id)?);
                snapshot.edges.extend(super::snapshot::ownership_edges(
                    &self.config.id,
                    &GraphEntityId::Component(id.clone()),
                ));
            }
        }
        snapshot
            .edges
            .extend(Self::query_input_edges(&publication, &assembled));
        for (from, to) in publication.desired.subscriptions.iter() {
            if assembled.contains(to) {
                snapshot.edges.push(GraphEdge {
                    from: GraphEntityId::Component(to.clone()),
                    to: GraphEntityId::Component(from.clone()),
                    relationship: RelationshipKind::SubscribesTo,
                });
            }
        }
        Ok(snapshot)
    }

    pub(crate) async fn configuration_snapshot_at(
        &self,
        publication: &GraphRegistrySnapshot,
    ) -> anyhow::Result<crate::config::snapshot::ConfigurationSnapshot> {
        use crate::{
            component_graph::{GraphEdge, RelationshipKind},
            config::snapshot::ConfigurationSnapshot,
        };
        let mut snapshot = ConfigurationSnapshot {
            instance_id: self.config.id.clone(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            sources: Vec::new(),
            continuous_models: Vec::new(),
            reactions: Vec::new(),
            edges: Vec::new(),
        };
        let declared_queries = self.query_declarations_at(publication)?;
        for id in declared_queries.keys() {
            snapshot
                .continuous_models
                .push(self.continuous_model_snapshot_at(publication, id)?);
            snapshot.edges.extend(super::snapshot::ownership_edges(
                &self.config.id,
                &GraphEntityId::Component(id.clone()),
            ));
        }
        snapshot.edges.extend(Self::query_input_edges(
            publication,
            declared_queries.keys(),
        ));
        for (from, to) in publication.desired.subscriptions.iter() {
            snapshot.edges.push(GraphEdge {
                from: GraphEntityId::Component(from.clone()),
                to: GraphEntityId::Component(to.clone()),
                relationship: RelationshipKind::Feeds,
            });
            if declared_queries.contains_key(to) {
                snapshot.edges.push(GraphEdge {
                    from: GraphEntityId::Component(to.clone()),
                    to: GraphEntityId::Component(from.clone()),
                    relationship: RelationshipKind::SubscribesTo,
                });
            }
        }
        Ok(snapshot)
    }
}
