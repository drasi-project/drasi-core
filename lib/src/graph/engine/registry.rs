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
use crate::graph::OperationEpoch;

#[derive(Clone, Default)]
pub(super) struct MetadataChanges {
    changes: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
    // A registry refresh can run before the controller handles the notification.
    // Only the delivery publisher may consume these pending statuses.
    deliveries: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
    changed: Arc<tokio::sync::Notify>,
}

impl MetadataChanges {
    pub(super) fn lock_recover(&self) -> std::sync::MutexGuard<'_, BTreeSet<ComponentId>> {
        self.changes.lock_recover()
    }

    pub(super) fn notify(&self) {
        self.changed.notify_one();
    }

    pub(super) fn delivery_changed(&self, id: ComponentId) {
        self.deliveries.lock_recover().insert(id);
        self.notify();
    }

    pub(super) fn take_deliveries(&self) -> BTreeSet<ComponentId> {
        std::mem::take(&mut *self.deliveries.lock_recover())
    }

    pub(super) async fn notified(&self) {
        self.changed.notified().await;
    }
}

/// A coherent current publication for in-process hosts. Weak bindings avoid a
/// cycle through components that themselves hold their graph's control handle.
/// Public inspection/history continues to contain no runtime handles.
#[derive(Clone)]
pub(crate) struct GraphRegistrySnapshot {
    pub desired: Arc<GraphSnapshot>,
    pub observed: Arc<ObservedGraph>,
    resources: im::OrdMap<ResourceId, specification::WeakResourceHandle>,
    configurations: im::OrdMap<ComponentId, CapturedComponentConfiguration>,
    query_apis: im::OrdMap<ComponentId, std::sync::Weak<crate::graph::QueryApi>>,
    source_schema_readers:
        im::OrdMap<ComponentId, std::sync::Weak<dyn crate::graph::SourceSchemaReader>>,
    source_schema_admissions: im::OrdMap<ComponentId, (Option<OperationEpoch>, bool)>,
    output_readers: im::OrdMap<ComponentId, crate::graph::WeakOutputReaders>,
    primary_ports: im::OrdMap<ComponentId, crate::graph::PortPrimaries>,
    factories: im::OrdMap<ImplementationIdentity, std::sync::Weak<dyn ComponentFactory>>,
    deferred_activation: im::OrdSet<ComponentId>,
    /// Each component's slot, for asking its live object to assess a change.
    slots: im::OrdMap<ComponentId, std::sync::Weak<controller::InstanceSlot>>,
}

impl GraphRegistrySnapshot {
    /// Status publications do not invalidate an otherwise coherent configuration.
    pub(crate) fn same_configuration_as(&self, other: &Self) -> bool {
        self.desired.id == other.desired.id
            && self.desired.revision == other.desired.revision
            && self.observed.run_epoch == other.observed.run_epoch
            && self.configurations == other.configurations
            && self.primary_ports == other.primary_ports
            && self.observed.components.len() == other.observed.components.len()
            && self.observed.components.iter().all(|(id, component)| {
                other
                    .observed
                    .components
                    .get(id)
                    .is_some_and(|next| component.generation == next.generation)
            })
            && self.observed.resources.len() == other.observed.resources.len()
            && self.observed.resources.iter().all(|(id, resource)| {
                other
                    .observed
                    .resources
                    .get(id)
                    .is_some_and(|next| resource.generation == next.generation)
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        desired: Arc<GraphSnapshot>,
        observed: Arc<ObservedGraph>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
        configurations: im::OrdMap<ComponentId, CapturedComponentConfiguration>,
        query_apis: im::OrdMap<ComponentId, std::sync::Weak<crate::graph::QueryApi>>,
        source_schema_readers: im::OrdMap<
            ComponentId,
            std::sync::Weak<dyn crate::graph::SourceSchemaReader>,
        >,
        output_readers: im::OrdMap<ComponentId, crate::graph::WeakOutputReaders>,
        factories: &BTreeMap<ImplementationIdentity, Arc<dyn ComponentFactory>>,
        deferred_activation: im::OrdSet<ComponentId>,
    ) -> Self {
        Self {
            desired: desired.clone(),
            observed,
            configurations,
            query_apis,
            source_schema_readers,
            source_schema_admissions: im::OrdMap::new(),
            output_readers,
            primary_ports: desired
                .specifications
                .iter()
                .filter_map(|(id, specification)| {
                    factories
                        .get(&specification.implementation)
                        .map(|factory| (id.clone(), factory.primary_ports()))
                })
                .collect(),
            deferred_activation,
            factories: factories
                .iter()
                .map(|(id, factory)| (id.clone(), Arc::downgrade(factory)))
                .collect(),
            resources: resources
                .iter()
                .map(|(id, handle)| (id.clone(), handle.downgrade()))
                .collect(),
            slots: im::OrdMap::new(),
        }
    }

    /// Asks the live object of `id` to assess a change from `current` to
    /// `proposed`. Its answer may only lower the boundary of the plan the
    /// fingerprints give (7.3).
    pub(crate) fn assess_live(
        &self,
        id: &ComponentId,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<crate::graph::LiveAnswer> {
        match self.slots.get(id).and_then(std::sync::Weak::upgrade) {
            Some(slot) => slot.assess_update(current, proposed),
            None => Ok(crate::graph::LiveAnswer::Unavailable),
        }
    }

    pub(crate) fn configuration_snapshot(&self) -> GraphResult<GraphConfigurationSnapshot> {
        Ok(GraphConfigurationSnapshot {
            topology: self.desired.select(super::super::GraphSelection::All)?,
            configurations: self
                .configurations
                .iter()
                .map(|(id, value)| (id.clone(), value.clone()))
                .collect(),
        })
    }

    pub(crate) fn resource(&self, id: &ResourceId) -> GraphResult<ResourceHandle> {
        self.resources
            .get(id)
            .ok_or_else(|| {
                topology(format!(
                    "resource {id} is not bound in this graph publication"
                ))
            })?
            .upgrade()
            .ok_or(GraphError::StaleGeneration)
    }

    pub(crate) fn component_configuration(
        &self,
        id: &ComponentId,
    ) -> Option<&CapturedComponentConfiguration> {
        self.configurations.get(id)
    }

    pub(crate) fn factory(
        &self,
        implementation: &ImplementationIdentity,
    ) -> Option<Arc<dyn ComponentFactory>> {
        self.factories
            .get(implementation)
            .and_then(std::sync::Weak::upgrade)
    }

    pub(crate) fn has_query_authoring(&self, specification: &ComponentSpecification) -> bool {
        self.factory(&specification.implementation)
            .is_some_and(|factory| factory.query_authoring().is_some())
    }

    pub(crate) fn authored_query_configuration(
        &self,
        specification: &ComponentSpecification,
    ) -> Option<anyhow::Result<crate::config::ResolvedQueryConfig>> {
        self.factory(&specification.implementation)
            .and_then(|factory| {
                factory
                    .query_authoring()
                    .map(|authoring| authoring.query_configuration(specification, &self.desired.id))
            })
    }

    pub(crate) fn query_api(&self, id: &ComponentId) -> Option<Arc<crate::graph::QueryApi>> {
        self.query_apis.get(id).and_then(std::sync::Weak::upgrade)
    }

    /// The providers published for one component generation, if it registered any.
    pub(crate) fn output_readers(
        &self,
        id: &ComponentId,
    ) -> Option<&crate::graph::WeakOutputReaders> {
        self.output_readers.get(id)
    }

    pub(crate) fn activation_is_deferred(&self, id: &ComponentId) -> bool {
        self.deferred_activation.contains(id)
    }

    pub(crate) fn output_endpoint(
        &self,
        component: &ComponentId,
        explicit: Option<&PortId>,
    ) -> GraphResult<Endpoint> {
        let node = self
            .desired
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == component)
            .ok_or_else(|| topology(format!("unknown input component {component}")))?;
        let primaries = self
            .primary_ports
            .get(component)
            .cloned()
            .unwrap_or_default();
        let port = primaries.resolve(node.descriptor.ports(), PortDirection::Output, explicit)?;
        Ok(Endpoint::new(component.clone(), port))
    }

    pub(crate) fn source_schema_reader(
        &self,
        id: &ComponentId,
    ) -> GraphResult<Option<Arc<dyn crate::graph::SourceSchemaReader>>> {
        self.source_schema_readers
            .get(id)
            .map(|reader| reader.upgrade().ok_or(GraphError::StaleGeneration))
            .transpose()
    }

    /// None precedes the controller's first construction metadata publication.
    pub(crate) fn source_schema_admission(
        &self,
        id: &ComponentId,
    ) -> Option<(Option<OperationEpoch>, bool)> {
        self.source_schema_admissions.get(id).copied()
    }
}

fn slots(graph: &Graph) -> im::OrdMap<ComponentId, std::sync::Weak<controller::InstanceSlot>> {
    graph
        .ids
        .iter()
        .map(|(id, index)| (id.clone(), Arc::downgrade(&graph.components[*index])))
        .collect()
}

pub(super) fn publish(graph: &Graph) {
    let changed = std::mem::take(&mut *graph.metadata_changes.lock_recover());
    let desired = graph.desired.borrow().clone();
    let observed = graph.observed();
    graph
        .observability
        .telemetry
        .publish_components(&observed, Some(&graph.peers));
    let previous = graph.registry.borrow().clone();
    let next = if !Arc::ptr_eq(&previous.desired, &desired) {
        let mut next = GraphRegistrySnapshot::new(
            desired,
            observed,
            &graph.resource_handles,
            graph
                .ids
                .iter()
                .map(|(id, index)| (id.clone(), graph.components[*index].configuration()))
                .collect(),
            graph
                .ids
                .iter()
                .filter_map(|(id, index)| {
                    graph.components[*index]
                        .query_api()
                        .map(|api| (id.clone(), api))
                })
                .collect(),
            graph
                .ids
                .iter()
                .filter_map(|(id, index)| {
                    graph.components[*index]
                        .source_schema_reader()
                        .map(|reader| (id.clone(), reader))
                })
                .collect(),
            graph
                .ids
                .iter()
                .filter_map(|(id, index)| {
                    graph.components[*index]
                        .output_readers()
                        .map(|readers| (id.clone(), readers))
                })
                .collect(),
            &graph.factories,
            graph.deferred_activation.clone(),
        );
        next.slots = slots(graph);
        for (id, index) in &graph.ids {
            let (reservation, captured, reader) =
                graph.components[*index].source_schema_admission();
            replace_optional(&mut next.source_schema_readers, id, reader);
            next.source_schema_admissions
                .insert(id.clone(), (reservation, captured));
        }
        next
    } else {
        let mut next = (*previous).clone();
        next.observed = observed.clone();
        next.slots = slots(graph);
        next.deferred_activation = graph.deferred_activation.clone();
        for id in changed {
            if let Some(index) = graph.ids.get(&id) {
                let slot = &graph.components[*index];
                next.configurations.insert(id.clone(), slot.configuration());
                replace_optional(&mut next.query_apis, &id, slot.query_api());
                let (reservation, captured, reader) = slot.source_schema_admission();
                replace_optional(&mut next.source_schema_readers, &id, reader);
                next.source_schema_admissions
                    .insert(id.clone(), (reservation, captured));
                replace_optional(&mut next.output_readers, &id, slot.output_readers());
            } else {
                next.configurations.remove(&id);
                next.query_apis.remove(&id);
                next.source_schema_readers.remove(&id);
                next.source_schema_admissions.remove(&id);
                next.output_readers.remove(&id);
            }
        }
        for change in previous.observed.resources.diff(&observed.resources) {
            let id = match change {
                im::ordmap::DiffItem::Add(id, _) | im::ordmap::DiffItem::Remove(id, _) => id,
                im::ordmap::DiffItem::Update { new: (id, _), .. } => id,
            };
            match graph.resource_handles.get(id) {
                Some(handle) => {
                    next.resources.insert(id.clone(), handle.downgrade());
                }
                None => {
                    next.resources.remove(id);
                }
            }
        }
        next
    };
    graph.registry.send_replace(Arc::new(next));
}

fn replace_optional<T: Clone>(
    map: &mut im::OrdMap<ComponentId, T>,
    id: &ComponentId,
    value: Option<T>,
) {
    match value {
        Some(value) => {
            map.insert(id.clone(), value);
        }
        None => {
            map.remove(id);
        }
    }
}

pub(super) fn publish_observed(
    registry: &watch::Sender<Arc<GraphRegistrySnapshot>>,
    observed: Arc<ObservedGraph>,
) {
    registry.send_modify(|current| {
        let mut next = (**current).clone();
        next.observed = observed;
        *current = Arc::new(next);
    });
}

impl GraphControl {
    pub(crate) fn registry_snapshot(&self) -> Arc<GraphRegistrySnapshot> {
        self.registry.borrow().clone()
    }

    pub(crate) fn subscribe_registry(&self) -> watch::Receiver<Arc<GraphRegistrySnapshot>> {
        self.registry.clone()
    }

    /// Capture topology and component configuration from one graph publication.
    /// Does not quiesce components, poll their getters, or serialize queued data.
    pub fn configuration_snapshot(&self) -> GraphResult<GraphConfigurationSnapshot> {
        self.registry_snapshot().configuration_snapshot()
    }
}

#[cfg(test)]
mod tests;
