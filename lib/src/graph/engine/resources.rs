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
use crate::graph::ResourceOwnership;

pub(super) fn construction_order<'a>(
    specifications: impl IntoIterator<Item = &'a ResourceSpecification>,
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
) -> GraphResult<Vec<ResourceId>> {
    dependency_order(specifications, dependencies, false)
}

pub(super) fn cleanup_order<'a>(
    specifications: impl IntoIterator<Item = &'a ResourceSpecification>,
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
) -> GraphResult<Vec<ResourceId>> {
    dependency_order(specifications, dependencies, true)
}

// INVARIANT: declared resource; declared dependent
#[allow(clippy::expect_used)]
fn dependency_order<'a>(
    specifications: impl IntoIterator<Item = &'a ResourceSpecification>,
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    cleanup: bool,
) -> GraphResult<Vec<ResourceId>> {
    let mut declarations = BTreeMap::new();
    for specification in specifications {
        if declarations
            .insert(specification.id.clone(), specification)
            .is_some()
        {
            return Err(topology("duplicate resource specification"));
        }
    }
    let specifications = declarations;
    let mut remaining: BTreeMap<_, usize> =
        specifications.keys().map(|id| (id.clone(), 0)).collect();
    let mut dependents = BTreeMap::<ResourceId, Vec<ResourceId>>::new();
    for (id, required) in dependencies {
        let resource = specifications
            .get(id)
            .ok_or_else(|| topology(format!("undeclared dependent resource {id}")))?;
        for (dependency, role) in required {
            let Some(parent) = specifications.get(dependency) else {
                continue;
            };
            if parent.purpose != *role {
                return Err(topology(format!(
                    "resource {id} dependency {dependency} has the wrong role"
                )));
            }
            if resource.ownership == ResourceOwnership::Borrowed
                && parent.ownership == ResourceOwnership::Graph
            {
                return Err(topology(
                    "a borrowed resource cannot retain a graph-owned dependency",
                ));
            }
            let (first, next) = if cleanup {
                (id, dependency)
            } else {
                (dependency, id)
            };
            *remaining.get_mut(next).expect("declared resource") += 1;
            dependents
                .entry(first.clone())
                .or_default()
                .push(next.clone());
        }
    }
    let mut ready: BTreeSet<_> = remaining
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::with_capacity(specifications.len());
    while let Some(id) = ready.pop_first() {
        for dependent in dependents.get(&id).into_iter().flatten() {
            let count = remaining.get_mut(dependent).expect("declared dependent");
            *count -= 1;
            if *count == 0 {
                ready.insert(dependent.clone());
            }
        }
        order.push(id);
    }
    if order.len() != specifications.len() {
        return Err(topology("resource dependency cycle"));
    }
    Ok(order)
}

pub(super) fn include_dependents(
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    selected: &mut BTreeSet<ResourceId>,
) {
    loop {
        let before = selected.len();
        for (id, required) in dependencies {
            if required
                .keys()
                .any(|dependency| selected.contains(dependency))
            {
                selected.insert(id.clone());
            }
        }
        if selected.len() == before {
            break;
        }
    }
}

pub(super) fn include_dependencies(
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    selected: &mut BTreeSet<ResourceId>,
) {
    loop {
        let before = selected.len();
        let required: Vec<_> = selected
            .iter()
            .flat_map(|id| {
                dependencies
                    .get(id)
                    .into_iter()
                    .flat_map(|values| values.keys().cloned())
            })
            .collect();
        selected.extend(required);
        if selected.len() == before {
            break;
        }
    }
}

pub(super) fn ensure_released_dependents(graph: &Graph, id: &ResourceId) -> GraphResult<()> {
    if let Some((dependent, _)) =
        graph
            .snapshot
            .resource_dependencies
            .iter()
            .find(|(dependent, required)| {
                required.contains_key(id)
                    && (graph.resource_handles.contains_key(*dependent)
                        || graph.pending_resource_cleanup.contains_key(*dependent)
                        || graph.tasks.resources.contains(dependent))
            })
    {
        return Err(GraphError::ResourceCleanup {
            resource: id.clone(),
            source: anyhow::anyhow!("dependent resource {dependent} has not released ownership"),
        });
    }
    Ok(())
}

pub(super) fn validate_constructed_dependencies(
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    handles: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    for (id, required) in dependencies {
        if !handles.contains_key(id) {
            continue;
        }
        for (dependency, role) in required {
            if !handles
                .get(dependency)
                .is_some_and(|handle| handle.purpose() == *role)
            {
                return Err(topology(format!(
                    "constructed resource {id} requires an available {dependency} binding"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "internals")]
impl GraphControl {
    /// Queue explicitly reported plugin provenance without mutating descriptors.
    ///
    /// This call and the controller both refuse an origin that conflicts with the declared one or
    /// with one that was taken before. The call does not wait for the controller: a conflict that
    /// the controller finds stays on the observation of the component.
    pub fn observe_plugin(
        &self,
        component: &ComponentId,
        generation: ComponentGeneration,
        plugin: PluginIdentity,
    ) -> GraphResult<()> {
        self.validate_observation_generation(component, generation)?;
        validate_plugin(&self.desired_snapshot(), component, &plugin)?;
        self.queue_observation(controller::Command::ObservePlugin {
            component: component.clone(),
            generation,
            plugin,
        })
    }

    fn validate_observation_generation(
        &self,
        component: &ComponentId,
        generation: ComponentGeneration,
    ) -> GraphResult<()> {
        if self
            .observed()
            .components
            .get(component)
            .is_none_or(|node| node.generation != generation)
        {
            return Err(GraphError::StaleGeneration);
        }
        Ok(())
    }

    fn queue_observation(&self, command: controller::Command) -> GraphResult<()> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                tokio::sync::mpsc::error::TrySendError::Full(_) => GraphError::ObservationQueueFull,
                tokio::sync::mpsc::error::TrySendError::Closed(_) => GraphError::ControllerClosed,
            })
    }
}

pub(super) fn observe_plugin(
    graph: &mut Graph,
    component: &ComponentId,
    generation: ComponentGeneration,
    plugin: super::PluginIdentity,
) -> GraphResult<()> {
    let state = graph.observed();
    if state
        .components
        .get(component)
        .is_none_or(|node| node.generation != generation)
    {
        return Err(GraphError::StaleGeneration);
    }
    validate_plugin(&graph.snapshot, component, &plugin)?;
    if graph.snapshot.component_plugins.get(component) == Some(&plugin) {
        return Ok(());
    }
    let revision = graph
        .snapshot
        .revision
        .0
        .checked_add(1)
        .ok_or_else(|| GraphError::internal("graph revision exhausted"))?;
    graph.snapshot.revision = GraphRevision(revision);
    graph
        .snapshot
        .component_plugins
        .insert(component.clone(), plugin);
    graph.publish_desired();
    controller::update(graph, |state| state.revision = GraphRevision(revision));
    Ok(())
}

fn validate_plugin(
    snapshot: &GraphSnapshot,
    component: &ComponentId,
    plugin: &PluginIdentity,
) -> GraphResult<()> {
    validate_identifier("plugin", &plugin.id)?;
    validate_identifier("plugin version", &plugin.version)?;
    let declared = snapshot
        .nodes
        .iter()
        .find(|node| node.descriptor.id() == component)
        .and_then(|node| node.descriptor.plugin_identity())
        .or_else(|| {
            snapshot
                .specifications
                .get(component)
                .and_then(|spec| spec.implementation.plugin.as_ref())
        })
        .or_else(|| snapshot.component_plugins.get(component));
    if declared.is_some_and(|declared| declared != plugin) {
        return Err(GraphError::Validation {
            component: component.clone(),
            source: anyhow::anyhow!("reported plugin identity differs from declared provenance"),
        });
    }
    Ok(())
}

pub(super) fn same_provider(left: &ResourceHandle, right: &ResourceHandle) -> bool {
    left.same_shared_instance(right)
}

#[cfg(test)]
mod tests;
