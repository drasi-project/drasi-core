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

//! Desired mutations and their preview: the planned changes, protections and dependent closures.

use super::*;

/// Desired mutations are descriptions, not constructed instances or resolved secrets.
/// Supply new external instances/providers separately when executing the preview.
#[derive(Debug, Clone)]
pub enum DesiredMutation {
    /// Apply a complete graph definition, preserving unchanged live instances.
    /// The graph ID must match. External bindings must be supplied explicitly.
    SetTopology(DesiredTopology),
    PutComponent(DesiredComponent),
    /// Replace even when the desired description is unchanged.
    ReplaceComponent(DesiredComponent),
    /// Explicit capability-backed update; unsupported updates are rejected.
    UpdateComponent(DesiredComponent),
    /// Change only graph-owned metadata without reconstructing or restarting a component.
    RenameComponent {
        component: ComponentId,
        name: crate::graph::engine::ComponentName,
    },
    RemoveComponents {
        selection: GraphSelection,
        policy: RemovalPolicy,
    },
    Bind(DesiredRelationship),
    SetSubscriptions {
        subscriber: ComponentId,
        producers: Vec<ComponentId>,
    },
    Unbind {
        edge: EdgeDefinition,
        policy: RemovalPolicy,
    },
    PutResource(ResourceSpecification),
    SetResourceDependencies {
        resource: ResourceId,
        dependencies: BTreeMap<ResourceId, ResourcePurpose>,
    },
    RebindResource(ResourceId),
    RemoveResource {
        resource: ResourceId,
        policy: RemovalPolicy,
    },
    Restart(GraphSelection),
    Retry(GraphSelection),
}

/// Immutable impact at one desired revision and set of construction/operation epochs.
/// Execution repeats preflight against actual bindings before changing anything.
#[derive(Debug, Clone)]
pub struct ReconciliationPreview {
    pub(super) revision: GraphRevision,
    pub(super) desired: DesiredTopology,
    pub(super) changes: Vec<DesiredMutation>,
    pub(super) create: BTreeSet<ComponentId>,
    pub(super) replace: BTreeSet<ComponentId>,
    pub(super) update: BTreeSet<ComponentId>,
    pub(super) remove: BTreeSet<ComponentId>,
    pub(super) restart: BTreeSet<ComponentId>,
    pub(super) first_input_starts: BTreeSet<ComponentId>,
    pub(super) reactivate: BTreeSet<ComponentId>,
    pub(super) pause: BTreeSet<ComponentId>,
    pub(super) rebind: BTreeSet<EdgeDefinition>,
    pub(super) unbind: BTreeSet<EdgeDefinition>,
    pub(super) resources: BTreeSet<ResourceId>,
    pub(super) remove_resources: BTreeSet<ResourceId>,
    pub(super) observation_resources: BTreeSet<ResourceId>,
    pub(super) drain: BTreeSet<ComponentId>,
    pub(super) epochs: BTreeMap<ComponentId, (ComponentGeneration, OperationEpoch)>,
    pub(super) updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    pub(in crate::graph::engine::controller) delete_owned_resources: BTreeSet<ComponentId>,
    /// The components this plan retries, each with the count of the graph's
    /// own retries that its record gets. A retry that is asked for starts
    /// the count again at zero, which is the value a preview gives; the
    /// reconciliation that retries by itself writes the next count.
    pub(in crate::graph::engine::controller) retried: BTreeMap<ComponentId, u32>,
}

impl ReconciliationPreview {
    pub(super) fn same_impact(&self, other: &Self) -> bool {
        self.desired == other.desired
            && self.create == other.create
            && self.replace == other.replace
            && self.update == other.update
            && self.remove == other.remove
            && self.restart == other.restart
            && self.first_input_starts == other.first_input_starts
            && self.reactivate == other.reactivate
            && self.pause == other.pause
            && self.rebind == other.rebind
            && self.unbind == other.unbind
            && self.resources == other.resources
            && self.remove_resources == other.remove_resources
            && self.observation_resources == other.observation_resources
            && self.drain == other.drain
            && self.epochs == other.epochs
            && self.updates == other.updates
    }

    pub fn revision(&self) -> GraphRevision {
        self.revision
    }
    pub fn desired(&self) -> &DesiredTopology {
        &self.desired
    }
    pub fn created(&self) -> &BTreeSet<ComponentId> {
        &self.create
    }
    pub fn replaced(&self) -> &BTreeSet<ComponentId> {
        &self.replace
    }
    pub fn updated(&self) -> &BTreeSet<ComponentId> {
        &self.update
    }
    pub fn removed(&self) -> &BTreeSet<ComponentId> {
        &self.remove
    }
    pub fn restarted(&self) -> &BTreeSet<ComponentId> {
        &self.restart
    }
    pub fn resumed(&self) -> &BTreeSet<ComponentId> {
        &self.reactivate
    }
    /// Pausing does not call stop/start, discard admitted data, or change generation.
    pub fn paused(&self) -> &BTreeSet<ComponentId> {
        &self.pause
    }
    pub fn rebound(&self) -> &BTreeSet<EdgeDefinition> {
        &self.rebind
    }
    pub fn unbound(&self) -> &BTreeSet<EdgeDefinition> {
        &self.unbind
    }

    /// The members of the pause that this plan leaves as they are: a
    /// creation whose first connections the plan makes, and a deferred
    /// build that waits for a part (`ObservedComponent::build_deferred`),
    /// which has no object to pause and holds no connection of another
    /// component (`ObservedGraph::subscriber_holds_producer`).
    pub(in crate::graph::engine::controller) fn retained_initial_creations(
        &self,
        graph: &Graph,
        operations: &Operations,
    ) -> BTreeSet<ComponentId> {
        let initial_binding_members: BTreeSet<_> = self
            .rebind
            .iter()
            .filter(|definition| {
                !graph
                    .edges
                    .values()
                    .any(|edge| &edge.definition == *definition)
            })
            .flat_map(|edge| [edge.from.component.clone(), edge.to.component.clone()])
            .collect();
        let existing_binding_changes: BTreeSet<_> = graph
            .edges
            .values()
            .filter(|edge| {
                self.rebind.contains(&edge.definition) || self.unbind.contains(&edge.definition)
            })
            .flat_map(|edge| {
                [edge.definition.from.component.clone(), edge.definition.to.component.clone()]
            })
            .collect();
        let observed = graph.observed();
        self.pause
            .iter()
            .filter(|id| {
                initial_binding_members.contains(*id)
                    || observed
                        .components
                        .get(*id)
                        .is_some_and(ObservedComponent::build_deferred)
            })
            .filter(|id| {
                if self.remove.contains(*id)
                    || self.replace.contains(*id)
                    || self.update.contains(*id)
                    || self.restart.contains(*id)
                    || existing_binding_changes.contains(*id)
                {
                    return false;
                }
                let Some(&index) = graph.ids.get(*id) else {
                    return false;
                };
                let creating = operations.active.get(&index).map_or_else(
                    || operations.pending_creation.get(&index) == Some(&Operation::Create),
                    |active| active.operation == Operation::Create,
                );
                creating
                    && observed.components.get(*id).is_some_and(|node| {
                        node.failure.is_none()
                            && matches!(
                                node.realization,
                                RealizationState::Pending
                                    | RealizationState::Creating
                                    | RealizationState::Blocked
                            )
                    })
                    && self.desired.components.iter().any(|node| {
                        node.descriptor.id() == *id
                            && node.input_merge == graph.nodes[index].input_merge
                    })
            })
            .cloned()
            .collect()
    }
}

pub(in crate::graph::engine::controller) fn check_protected(
    graph: &Graph,
    preview: &ReconciliationPreview,
) -> GraphResult<()> {
    let old = graph.snapshot.select(GraphSelection::All)?;
    let target = &preview.desired;
    for id in &graph.protected_components {
        if old
            .components
            .iter()
            .find(|node| node.descriptor.id() == id)
            != target
                .components
                .iter()
                .find(|node| node.descriptor.id() == id)
            || preview.replace.contains(id)
            || preview.update.contains(id)
            || preview.restart.contains(id)
            || old.component_resources.get(id) != target.component_resources.get(id)
            || old.component_plugins.get(id) != target.component_plugins.get(id)
            || old.readiness_required.contains(id) != target.readiness_required.contains(id)
        {
            return Err(topology(format!("component {id} is managed by DrasiLib")));
        }
    }
    for id in &graph.protected_resources {
        if old.resources.iter().find(|resource| &resource.id == id)
            != target.resources.iter().find(|resource| &resource.id == id)
            || old.resource_configurations.get(id) != target.resource_configurations.get(id)
            || old.resource_dependencies.get(id) != target.resource_dependencies.get(id)
            || preview.resources.contains(id)
            || preview.remove_resources.contains(id)
        {
            return Err(topology(format!("resource {id} is managed by DrasiLib")));
        }
    }
    let protected_edges = |topology: &DesiredTopology| {
        topology
            .relationships
            .iter()
            .chain(&topology.boundary_relationships)
            .filter(|edge| {
                graph
                    .protected_components
                    .contains(&edge.definition.from.component)
                    || graph
                        .protected_components
                        .contains(&edge.definition.to.component)
            })
            .map(|edge| (edge.definition.clone(), edge.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let protected_links = |links: &[(ComponentId, ComponentId)]| {
        links
            .iter()
            .filter(|(from, to)| {
                graph.protected_components.contains(from) || graph.protected_components.contains(to)
            })
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    let protected_recovery = |desired: &DesiredTopology| {
        desired
            .recovery_requirements
            .iter()
            .filter(|requirement| {
                !recovery_participants(desired, &requirement.subscriber)
                    .is_disjoint(&graph.protected_components)
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    if protected_edges(&old) != protected_edges(target)
        || protected_links(&old.subscriptions) != protected_links(&target.subscriptions)
        || protected_recovery(&old) != protected_recovery(target)
        || (!graph.protected_components.is_empty() && old.requirements != target.requirements)
    {
        return Err(topology("connection configuration is managed by DrasiLib"));
    }
    Ok(())
}

pub(super) fn recovery_participants(
    desired: &DesiredTopology,
    subscriber: &ComponentId,
) -> BTreeSet<ComponentId> {
    recovery::participants(
        subscriber,
        desired
            .relationships
            .iter()
            .chain(&desired.boundary_relationships)
            .map(|edge| {
                (
                    &edge.definition.from.component,
                    &edge.definition.to.component,
                )
            })
            .chain(desired.subscriptions.iter().map(|(from, to)| (from, to))),
    )
}

pub(super) fn selected_ids(
    graph: &Graph,
    selection: &GraphSelection,
) -> GraphResult<BTreeSet<ComponentId>> {
    Ok(select(graph, selection)?
        .into_iter()
        .map(|index| graph.nodes[index].descriptor.id().clone())
        .collect())
}

pub(super) fn dependent_closure(desired: &DesiredTopology, selected: &mut BTreeSet<ComponentId>) {
    loop {
        let before = selected.len();
        for edge in &desired.relationships {
            if selected.contains(&edge.definition.from.component) {
                selected.insert(edge.definition.to.component.clone());
            }
        }
        for (from, to) in &desired.subscriptions {
            if selected.contains(from) {
                selected.insert(to.clone());
            }
        }
        if before == selected.len() {
            break;
        }
    }
}

pub(super) fn resource_users(
    desired: &DesiredTopology,
    resource: &ResourceId,
) -> BTreeSet<ComponentId> {
    desired.component_resource_users(resource)
}

pub(super) fn remove_components(
    desired: &mut DesiredTopology,
    mut selected: BTreeSet<ComponentId>,
    policy: RemovalPolicy,
    observation_resources: &BTreeSet<ResourceId>,
) -> GraphResult<BTreeSet<ComponentId>> {
    if matches!(policy, RemovalPolicy::Cascade | RemovalPolicy::Drain) {
        dependent_closure(desired, &mut selected);
    }
    for (from, to) in &desired.subscriptions {
        if selected.contains(from) && !selected.contains(to) && policy == RemovalPolicy::Reject {
            return Err(topology(format!("component {from} is depended on by {to}")));
        }
    }
    let mut retained = Vec::new();
    for relationship in &desired.relationships {
        let from = selected.contains(&relationship.definition.from.component);
        let to = selected.contains(&relationship.definition.to.component);
        if !from && !to {
            retained.push(relationship.clone());
        } else if from != to {
            match policy {
                RemovalPolicy::Reject => {
                    return Err(topology("removal would leave a relationship dependency"))
                }
                RemovalPolicy::Orphan => {
                    if !relationship.policy.orphan_permitted
                        || relationship.policy.required_for_binding
                        || relationship.policy.required_for_creation
                    {
                        return Err(topology("relationship does not permit orphaning"));
                    }
                    desired.boundary_relationships.push(relationship.clone());
                }
                RemovalPolicy::Cascade | RemovalPolicy::Drain => {}
            }
        }
    }
    desired.relationships = retained;
    desired
        .components
        .retain(|node| !selected.contains(node.descriptor.id()));
    let detached: BTreeSet<_> = desired
        .component_resources
        .iter()
        .filter(|(id, _)| selected.contains(*id))
        .flat_map(|(_, resources)| resources.iter().cloned())
        .collect();
    desired
        .component_resources
        .retain(|id, _| !selected.contains(id));
    desired.subscriptions.retain(|(from, to)| {
        !selected.contains(to) && (policy == RemovalPolicy::Orphan || !selected.contains(from))
    });
    desired
        .readiness_required
        .retain(|id| !selected.contains(id));
    desired
        .component_plugins
        .retain(|id, _| !selected.contains(id));
    let unused: BTreeSet<_> = detached
        .into_iter()
        .filter(|id| {
            observation_resources.contains(id)
                && resource_users(desired, id).is_empty()
                && !desired
                    .resource_dependencies
                    .values()
                    .any(|dependencies| dependencies.contains_key(id))
        })
        .collect();
    desired
        .resources
        .retain(|resource| !unused.contains(&resource.id));
    desired
        .resource_configurations
        .retain(|id, _| !unused.contains(id));
    desired
        .resource_dependencies
        .retain(|id, _| !unused.contains(id));
    desired.boundary_relationships.retain(|edge| {
        desired.components.iter().any(|node| {
            node.descriptor.id() == &edge.definition.from.component
                || node.descriptor.id() == &edge.definition.to.component
        })
    });
    Ok(selected)
}

pub(in crate::graph::engine::controller) fn preview(
    graph: &Graph,
    changes: Vec<DesiredMutation>,
) -> GraphResult<ReconciliationPreview> {
    preview_with_updates(graph, changes, BTreeMap::new())
}

pub(in crate::graph::engine::controller) fn preview_with_updates(
    graph: &Graph,
    changes: Vec<DesiredMutation>,
    mut updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
) -> GraphResult<ReconciliationPreview> {
    let mut desired = graph.snapshot.select(GraphSelection::All)?;
    let old = desired.clone();
    let mut forced = BTreeSet::new();
    let mut retries = BTreeSet::new();
    let mut updating = BTreeSet::new();
    let mut restart = BTreeSet::new();
    let mut resources = BTreeSet::new();
    let mut remove_resources = BTreeSet::new();
    let mut observation_resources = graph.observation_resources.clone();
    let mut drain = BTreeSet::new();
    let mut explicit_binds = BTreeSet::new();
    for change in &changes {
        match change {
            DesiredMutation::SetTopology(target) => {
                if target.version != crate::graph::engine::DESIRED_TOPOLOGY_VERSION
                    || target.graph_id != desired.graph_id
                {
                    return Err(topology("desired topology identity or version mismatch"));
                }
                for resource in &target.resources {
                    if old.resources.iter().find(|prior| prior.id == resource.id) != Some(resource)
                        || old.resource_configurations.get(&resource.id)
                            != target.resource_configurations.get(&resource.id)
                        || old.resource_dependencies.get(&resource.id)
                            != target.resource_dependencies.get(&resource.id)
                        || !graph.resource_handles.contains_key(&resource.id)
                        || graph.resource_retired(&resource.id)
                        || graph
                            .observed()
                            .resources
                            .get(&resource.id)
                            .is_some_and(|state| {
                                state.realization != ResourceRealization::Created
                                    || state.failure.is_some()
                            })
                    {
                        resources.insert(resource.id.clone());
                        observation_resources.remove(&resource.id);
                    }
                }
                desired = target.clone();
            }
            DesiredMutation::SetSubscriptions {
                subscriber,
                producers,
            } => {
                if !desired
                    .components
                    .iter()
                    .any(|node| node.descriptor.id() == subscriber)
                    || producers.iter().any(|producer| producer == subscriber)
                {
                    return Err(topology("subscription declaration requires an existing subscriber and no self-reference"));
                }
                desired.subscriptions.retain(|(_, to)| to != subscriber);
                desired.subscriptions.extend(
                    producers
                        .iter()
                        .cloned()
                        .map(|from| (from, subscriber.clone())),
                );
                desired.subscriptions.sort();
                desired.subscriptions.dedup();
            }
            DesiredMutation::PutComponent(node)
            | DesiredMutation::ReplaceComponent(node)
            | DesiredMutation::UpdateComponent(node) => {
                let id = node.descriptor.id();
                if matches!(change, DesiredMutation::ReplaceComponent(_)) {
                    forced.insert(id.clone());
                }
                if matches!(change, DesiredMutation::UpdateComponent(_)) {
                    updating.insert(id.clone());
                }
                if let Some(existing) = desired
                    .components
                    .iter_mut()
                    .find(|existing| existing.descriptor.id() == id)
                {
                    *existing = node.clone();
                } else {
                    desired.components.push(node.clone());
                }
            }
            DesiredMutation::RenameComponent { component, name } => {
                let node = desired
                    .components
                    .iter_mut()
                    .find(|node| node.descriptor.id() == component)
                    .ok_or_else(|| topology(format!("unknown component {component}")))?;
                node.name = name.clone();
            }
            DesiredMutation::RemoveComponents { selection, policy } => {
                let removed = remove_components(
                    &mut desired,
                    selected_ids(graph, selection)?,
                    *policy,
                    &observation_resources,
                )?;
                if *policy == RemovalPolicy::Drain {
                    drain.extend(removed);
                }
            }
            DesiredMutation::Bind(edge) => {
                explicit_binds.insert(edge.definition.clone());
                desired
                    .boundary_relationships
                    .retain(|prior| prior.definition != edge.definition);
                let endpoints_exist =
                    [&edge.definition.from.component, &edge.definition.to.component]
                        .iter()
                        .all(|id| {
                            desired
                                .components
                                .iter()
                                .any(|node| node.descriptor.id() == *id)
                        });
                if !endpoints_exist {
                    if matches!(&edge.pipe, DesiredPipe::External { .. }) {
                        return Err(topology("opaque pipe bindings require declared endpoints"));
                    }
                    desired
                        .relationships
                        .retain(|prior| prior.definition != edge.definition);
                    desired.boundary_relationships.push(edge.clone());
                    continue;
                }
                if let Some(prior) = desired
                    .relationships
                    .iter_mut()
                    .find(|prior| prior.definition == edge.definition)
                {
                    *prior = edge.clone();
                } else {
                    desired.relationships.push(edge.clone());
                }
            }
            DesiredMutation::Unbind { edge, policy } => {
                let removed = if let Some(index) = desired
                    .relationships
                    .iter()
                    .position(|prior| &prior.definition == edge)
                {
                    desired.relationships.remove(index)
                } else if let Some(index) = desired
                    .boundary_relationships
                    .iter()
                    .position(|prior| &prior.definition == edge)
                {
                    desired.boundary_relationships.remove(index)
                } else {
                    return Err(topology("cannot unbind an undeclared relationship"));
                };
                let subscriber_declared = desired
                    .components
                    .iter()
                    .any(|node| node.descriptor.id() == &edge.to.component);
                if *policy == RemovalPolicy::Orphan {
                    desired.boundary_relationships.push(removed);
                } else if *policy == RemovalPolicy::Cascade && subscriber_declared {
                    remove_components(
                        &mut desired,
                        BTreeSet::from([edge.to.component.clone()]),
                        *policy,
                        &observation_resources,
                    )?;
                } else if *policy == RemovalPolicy::Drain && subscriber_declared {
                    drain.insert(edge.to.component.clone());
                }
            }
            DesiredMutation::PutResource(spec) => {
                crate::graph::engine::validate_identifier("resource binding", &spec.binding)?;
                observation_resources.remove(&spec.id);
                if let Some(prior) = desired
                    .resources
                    .iter_mut()
                    .find(|prior| prior.id == spec.id)
                {
                    if prior != spec {
                        resources.insert(spec.id.clone());
                        desired.resource_configurations.remove(&spec.id);
                    }
                    *prior = spec.clone();
                } else {
                    resources.insert(spec.id.clone());
                    desired.resources.push(spec.clone());
                }
            }
            DesiredMutation::RebindResource(id) => {
                if !desired.resources.iter().any(|resource| &resource.id == id) {
                    return Err(topology(format!("resource {id} was not declared")));
                }
                resources.insert(id.clone());
                observation_resources.remove(id);
                desired.resource_configurations.remove(id);
            }
            DesiredMutation::SetResourceDependencies {
                resource,
                dependencies,
            } => {
                if !desired
                    .resources
                    .iter()
                    .any(|specification| &specification.id == resource)
                {
                    return Err(topology(
                        "resource dependencies require a declared resource",
                    ));
                }
                let previous = desired
                    .resource_dependencies
                    .get(resource)
                    .cloned()
                    .unwrap_or_default();
                if previous != *dependencies {
                    resources.insert(resource.clone());
                    if dependencies.is_empty() {
                        desired.resource_dependencies.remove(resource);
                    } else {
                        desired
                            .resource_dependencies
                            .insert(resource.clone(), dependencies.clone());
                    }
                }
            }
            DesiredMutation::RemoveResource { resource, policy } => {
                if !desired.resources.iter().any(|spec| &spec.id == resource) {
                    return Err(topology("unknown resource"));
                }
                let mut affected = BTreeSet::from([resource.clone()]);
                desired.include_resource_dependents(&mut affected);
                if affected.len() > 1
                    && !matches!(policy, RemovalPolicy::Cascade | RemovalPolicy::Drain)
                {
                    return Err(topology("resource is still required by another resource"));
                }
                let users = resource_users(&desired, resource);
                let mut users = users;
                for edge in desired
                    .relationships
                    .iter()
                    .chain(&desired.boundary_relationships)
                    .filter(|edge| {
                        edge.pipe
                            .resource_dependencies()
                            .keys()
                            .any(|id| affected.contains(id))
                    })
                {
                    for id in [&edge.definition.from.component, &edge.definition.to.component] {
                        if desired
                            .components
                            .iter()
                            .any(|node| node.descriptor.id() == id)
                        {
                            users.insert(id.clone());
                        }
                    }
                }
                if !users.is_empty() {
                    if matches!(policy, RemovalPolicy::Cascade | RemovalPolicy::Drain) {
                        let removed = remove_components(
                            &mut desired,
                            users,
                            *policy,
                            &observation_resources,
                        )?;
                        if *policy == RemovalPolicy::Drain {
                            drain.extend(removed);
                        }
                    } else {
                        return Err(topology("resource is still referenced; remove optional references explicitly before orphaning"));
                    }
                }
                desired
                    .resources
                    .retain(|spec| !affected.contains(&spec.id));
                desired
                    .resource_configurations
                    .retain(|id, _| !affected.contains(id));
                desired
                    .resource_dependencies
                    .retain(|id, _| !affected.contains(id));
                remove_resources.extend(affected);
            }
            DesiredMutation::Restart(selection) => restart.extend(selected_ids(graph, selection)?),
            DesiredMutation::Retry(selection) => {
                for id in selected_ids(graph, selection)? {
                    retries.insert(id.clone());
                    let observed = &graph.observed().components[&id];
                    let Some(error) = observed.failure.as_ref() else {
                        return Err(topology(format!(
                            "component {id} has no visible failure to retry"
                        )));
                    };
                    // A retry request builds a failed creation again
                    // whatever its failure (`requestCreateAgain` in
                    // `spec/component_state.qnt`); without a request only a
                    // failure that can pass is retried.
                    if error.disposition != FailureDisposition::Retryable
                        && !(observed.realization == RealizationState::CreationFailed
                            && graph.retry_requests.lock_recover().contains(&id))
                    {
                        return Err(topology(
                            "terminal failure requires a specification change or removal",
                        ));
                    }
                    // A retry starts the same object again (`retryStart` in
                    // `spec/component_state.qnt`): a failure that can pass
                    // does not damage the object. A failed creation has no
                    // object to start, so the component is built again.
                    if matches!(
                        error.phase,
                        FailurePhase::Activation | FailurePhase::Processing | FailurePhase::Stop
                    ) {
                        restart.insert(id);
                    } else {
                        forced.insert(id);
                    }
                }
            }
        }
    }
    desired
        .validate_component_identities()
        .map_err(|error| graph.contextualize_conflict(error))?;
    desired.resolve_required_relationships();
    if old.recovery_requirements.iter().any(|requirement| {
        !desired.recovery_requirements.iter().any(|replacement| {
            replacement.subscriber == requirement.subscriber
                && replacement.scope == requirement.scope
                && requirement.guarantees.is_subset(&replacement.guarantees)
        })
    }) {
        return Err(topology(
            "live reconciliation cannot remove or weaken a recovery assertion",
        ));
    }
    let before = &old;
    let old_nodes: BTreeMap<_, _> = old
        .components
        .iter()
        .map(|node| (node.descriptor.id().clone(), node))
        .collect();
    remove_resources.extend(
        old.resources
            .iter()
            .filter(|resource| !desired.resources.iter().any(|new| new.id == resource.id))
            .map(|resource| resource.id.clone()),
    );
    let mut affected_resources: BTreeSet<_> = resources.union(&remove_resources).cloned().collect();
    old.include_resource_dependents(&mut affected_resources);
    desired.include_resource_dependents(&mut affected_resources);
    resources.extend(
        affected_resources
            .into_iter()
            .filter(|id| desired.resources.iter().any(|spec| &spec.id == id)),
    );
    let new_nodes: BTreeMap<_, _> = desired
        .components
        .iter()
        .map(|node| (node.descriptor.id().clone(), node))
        .collect();
    let remove: BTreeSet<_> = old_nodes
        .keys()
        .filter(|id| !new_nodes.contains_key(*id))
        .cloned()
        .collect();
    let create: BTreeSet<_> = new_nodes
        .keys()
        .filter(|id| !old_nodes.contains_key(*id))
        .cloned()
        .collect();
    let mut replace = BTreeSet::new();
    let mut pause = BTreeSet::new();
    for (id, node) in &new_nodes {
        let Some(old) = old_nodes.get(id) else {
            if updating.contains(id) {
                return Err(topology("cannot update an unconstructed component"));
            }
            continue;
        };
        let structural = node.descriptor != old.descriptor
            || node.role != old.role
            || node.completion != old.completion
            || node.streams != old.streams;
        let definition_changed = structural || node.construction != old.construction;
        let expected_update = updates.get(id).map(|update| update.operation_id.clone());
        let (live_update, reconstruct_failed_initialization, applied_update) = match graph
            .ids
            .get(id)
            .map(|index| graph.components[*index].take())
        {
            Some(Ok(instance)) => (
                instance.component.is_constructed() && !instance.disposed,
                instance.disposed && !instance.initialized,
                expected_update.is_some()
                    && instance.applied_update == expected_update
                    && instance.initialized
                    && !instance.disposal_started,
            ),
            Some(Err(GraphError::OperationInProgress)) => (true, false, false),
            Some(Err(error)) => return Err(error),
            None => (false, false, false),
        };
        if applied_update {
            updates.remove(id);
        }
        if (definition_changed || forced.contains(id) || updating.contains(id))
            && live_update
            && !graph.component_retired(id)
            && !retries.contains(id)
            && !updates.contains_key(id)
        {
            let (ComponentConstruction::Factory(current), ComponentConstruction::Factory(proposed)) =
                (&old.construction, &node.construction)
            else {
                return Err(topology(
                    "external components require explicit removal and addition",
                ));
            };
            let factory = graph
                .factories
                .get(&current.implementation)
                .ok_or_else(|| topology("component updates require a registered factory"))?;
            let assessment = crate::graph::engine::execution::GraphIdentity {
                graph: graph.snapshot.id.clone(),
                run_epoch: graph.observed().run_epoch,
                phase: FailurePhase::Validation,
            }
            .call(|| {
                let validation = |source| GraphError::Validation {
                    component: id.clone(),
                    source,
                };
                // An explicit replacement of an unchanged recipe recreates the
                // component by definition: neither the live object (a no-op)
                // nor the factory (which may need the actual input bindings)
                // plans it.
                if forced.contains(id) && !definition_changed {
                    return Ok(crate::graph::ComponentUpdatePlan {
                        mode: ComponentUpdateMode::Recreate,
                        data: ComponentUpdateData::Preserve,
                    });
                }
                // An application component is the program's object: the
                // program builds it again, and nothing else about it changes.
                if crate::application::kinds::is_application(&current.implementation)
                    && current != proposed
                {
                    return Err(validation(anyhow::anyhow!(
                        "an application component cannot change in place; only its name can change"
                    )));
                }
                let live = match graph.ids.get(id) {
                    Some(index) => graph.components[*index]
                        .assess_update(current, proposed)
                        .map_err(validation)?,
                    None => crate::graph::LiveAnswer::Unavailable,
                };
                // The plan follows from the fingerprints (7.3); the live
                // object may only lower its boundary.
                let (current_inputs, proposed_inputs) =
                    crate::graph::engine::comparable_inputs(before, &desired, id);
                let current_fingerprints = crate::graph::specification_fingerprints(
                    factory.as_ref(),
                    current,
                    &current_inputs,
                );
                let proposed_fingerprints = crate::graph::specification_fingerprints(
                    factory.as_ref(),
                    proposed,
                    &proposed_inputs,
                );
                let change = crate::graph::change_class(
                    factory.as_ref(),
                    crate::graph::UpdateSide {
                        specification: current,
                        fingerprints: &current_fingerprints,
                        inputs: &current_inputs,
                    },
                    crate::graph::UpdateSide {
                        specification: proposed,
                        fingerprints: &proposed_fingerprints,
                        inputs: &proposed_inputs,
                    },
                );
                let starting_state = crate::graph::takes_starting_state(&desired, id);
                Ok(crate::graph::plan_for_change(
                    change,
                    crate::graph::state_rebuild(factory.as_ref(), starting_state),
                    &live,
                    &factory.live_update_modes(proposed),
                ))
            })?;
            factory
                .validate_update_plan(current, proposed, assessment)
                .map_err(|source| GraphError::Validation {
                    component: id.clone(),
                    source,
                })?;
            updates.insert(
                id.clone(),
                ComponentUpdateExecution {
                    operation_id: uuid::Uuid::new_v4().to_string().into(),
                    plan: assessment,
                    current: Arc::new(current.clone()),
                    proposed: Arc::new(proposed.clone()),
                    require_confirmation: false,
                },
            );
        }
        if let Some(update) = updates.get(id) {
            let ComponentConstruction::Factory(proposed) = &node.construction else {
                return Err(topology(
                    "accepted updates require a registered target recipe",
                ));
            };
            if *update.proposed != *proposed {
                return Err(topology(
                    "accepted update does not match the target recipe or supported data guarantees",
                ));
            }
            let factory = graph
                .factories
                .get(&proposed.implementation)
                .ok_or_else(|| topology("accepted update factory is not registered"))?;
            factory
                .validate_update_plan(&update.current, proposed, update.plan)
                .map_err(|source| GraphError::Validation {
                    component: id.clone(),
                    source,
                })?;
            if update.plan.data != ComponentUpdateData::Preserve {
                if node.streams != old.streams {
                    return Err(topology(
                        "state reconstruction cannot change output streams",
                    ));
                }
                let recreated = updates
                    .iter()
                    .filter(|(_, update)| update.plan.mode == ComponentUpdateMode::Recreate)
                    .map(|(id, _)| id.clone())
                    .collect();
                desired
                    .validate_state_reset_subscribers(id, &recreated)
                    .map_err(|source| GraphError::Validation {
                        component: id.clone(),
                        source,
                    })?;
            }
            if update.plan.mode != ComponentUpdateMode::Recreate
                && !reconstruct_failed_initialization
            {
                updating.insert(id.clone());
                if update.plan.mode == ComponentUpdateMode::Restart {
                    restart.insert(id.clone());
                }
            } else {
                updating.remove(id);
                forced.insert(id.clone());
            }
        }
        // A retry request builds a failed creation again whatever its
        // failure (`requestCreateAgain` in `spec/component_state.qnt`).
        if forced.contains(id)
            && !definition_changed
            && !retries.contains(id)
            && graph.observed().components[id]
                .failure
                .as_ref()
                .is_some_and(|error| {
                    error.phase == FailurePhase::Creation
                        && error.disposition == FailureDisposition::Terminal
                })
        {
            return Err(topology(
                "terminal creation failure requires a changed specification",
            ));
        }
        if updating.contains(id) {
            let compatible = match (&old.construction, &node.construction) {
                (ComponentConstruction::Factory(old), ComponentConstruction::Factory(new)) => {
                    old.implementation == new.implementation && old.dependencies == new.dependencies
                }
                _ => false,
            };
            if structural || !compatible {
                return Err(topology(
                    "in-place update cannot change interfaces, resources or implementation",
                ));
            }
        } else if definition_changed || forced.contains(id) {
            replace.insert(id.clone());
        }
        if node.input_merge != old.input_merge || definition_changed {
            pause.insert(id.clone());
        }
    }
    for (id, node) in &new_nodes {
        let binds_inputs = match &node.construction {
            ComponentConstruction::Factory(specification) => graph
                .factories
                .get(&specification.implementation)
                .is_some_and(|factory| factory.binds_inputs()),
            _ => false,
        };
        if !binds_inputs || !old_nodes.contains_key(id) || replace.contains(id) {
            continue;
        }
        let bindings = |relationships: &[DesiredRelationship],
                        nodes: &BTreeMap<ComponentId, &DesiredComponent>| {
            crate::graph::engine::specification::collect_input_bindings(
                id,
                relationships.iter().map(|edge| &edge.definition),
                |endpoint| {
                    nodes
                        .get(&endpoint.component)
                        .and_then(|node| node.streams.get(&endpoint.port))
                        .cloned()
                },
                |endpoint| {
                    nodes.get(&endpoint.component).is_some_and(|node| {
                        crate::graph::engine::specification::is_bootstrap_port(
                            &node.descriptor,
                            &endpoint.port,
                        )
                    })
                },
            )
        };
        if bindings(&old.relationships, &old_nodes) != bindings(&desired.relationships, &new_nodes)
        {
            if updating.contains(id) {
                return Err(topology(
                    "in-place update cannot change the inputs of a component that binds them",
                ));
            }
            replace.insert(id.clone());
            pause.insert(id.clone());
        }
    }
    for id in &resources {
        replace.extend(
            resource_users(&desired, id)
                .into_iter()
                .filter(|id| old_nodes.contains_key(id)),
        );
    }
    if let Some(id) = updating
        .iter()
        .find(|id| replace.contains(*id) || remove.contains(*id))
    {
        return Err(topology(format!(
            "conflicting update and replacement/removal for {id}"
        )));
    }
    restart.retain(|id| !remove.contains(id) && !replace.contains(id));
    let old_edges: BTreeMap<_, _> = old
        .relationships
        .iter()
        .map(|edge| (edge.definition.clone(), edge))
        .collect();
    let new_edges: BTreeMap<_, _> = desired
        .relationships
        .iter()
        .map(|edge| (edge.definition.clone(), edge))
        .collect();
    // Resume normally keeps the current input baseline. The first state
    // connection to an already-running, unconnected input has no such baseline.
    let mut first_input_starts = BTreeSet::new();
    let before = graph.observed();
    for relation in desired
        .relationships
        .iter()
        .chain(&desired.boundary_relationships)
    {
        let edge = &relation.definition;
        let id = &edge.to.component;
        let Some(&index) = graph.ids.get(id) else {
            continue;
        };
        if first_input_starts.contains(id)
            || replace.contains(id)
            || updating.contains(id)
            || graph.snapshot.has_input_definition(id)
            || !before.components.get(id).is_some_and(|c| {
                c.lifecycle == ComponentLifecycle::Running && c.started && c.failure.is_none()
            })
        {
            continue;
        }
        let Some(subscriber) = graph.components[index].description()? else {
            continue;
        };
        if subscriber.local_seed {
            continue;
        }
        let target = &graph.nodes[index].descriptor;
        let requested = relation
            .policy
            .initial_state
            .or(subscriber.upstream_initial_state);
        let first_seed = subscriber
            .bootstrap_input(&edge.to.port)
            .is_some_and(|p| !p.source_relay);
        let first_state = target.state_port_for(&edge.to.port).is_some()
            && match requested {
                Some(requested) => requested,
                None => {
                    new_nodes.get(&edge.from.component).is_some_and(|node| {
                        node.descriptor.state_port_for(&edge.from.port).is_some()
                    }) || crate::graph::engine::state_lane::has_cut_reader(graph, &edge.from)
                }
            };
        if first_seed || first_state {
            first_input_starts.insert(id.clone());
            restart.insert(id.clone());
        }
    }
    let unbind: BTreeSet<_> = old_edges
        .keys()
        .filter(|edge| !new_edges.contains_key(*edge))
        .cloned()
        .collect();
    let mut rebind = BTreeSet::new();
    let mut reactivate = BTreeSet::new();
    for (edge, description) in &new_edges {
        let rebound = old_edges.get(edge).is_none_or(|old| {
            old.pipe != description.pipe
                || old.policy.initial_state != description.policy.initial_state
                || old.policy.state_transfer != description.policy.state_transfer
                || old.policy.bootstrap_window != description.policy.bootstrap_window
        });
        let resource_changed = graph
            .snapshot
            .edges
            .iter()
            .find(|prior| &prior.definition == edge)
            .is_some_and(|prior| prior.resources.keys().any(|id| resources.contains(id)));
        let missing_binding = graph
            .observed()
            .relationships
            .get(edge)
            .is_some_and(|observed| observed.binding != BindingState::Bound);
        if rebound
            || explicit_binds.contains(edge)
            || replace.contains(&edge.from.component)
            || resource_changed
            || (missing_binding && replace.contains(&edge.to.component))
            || (description.policy.rebind_on_subscriber_replace
                && replace.contains(&edge.to.component))
            || ([&edge.from.component, &edge.to.component].iter().any(|id| {
                restart.contains(*id)
                    && graph
                        .observed()
                        .components
                        .get(*id)
                        .is_some_and(|state| state.exhausted)
            }))
        {
            rebind.insert(edge.clone());
        }
    }
    loop {
        let before = (rebind.len(), restart.len(), reactivate.len(), pause.len());
        for edge in &rebind {
            if graph
                .observed()
                .components
                .get(&edge.to.component)
                .is_some_and(|state| state.exhausted)
            {
                reactivate.insert(edge.to.component.clone());
            }
        }
        for edge in new_edges.keys() {
            if reactivate.contains(&edge.from.component) {
                rebind.insert(edge.clone());
            }
        }
        for edge in rebind.iter().chain(&unbind) {
            pause.insert(edge.from.component.clone());
            pause.insert(edge.to.component.clone());
            if let Some(prior) = old_edges.get(edge) {
                if !prior.policy.dynamically_replaceable {
                    restart.insert(edge.from.component.clone());
                    restart.insert(edge.to.component.clone());
                }
            }
        }
        if before == (rebind.len(), restart.len(), reactivate.len(), pause.len()) {
            break;
        }
    }
    pause.extend(
        replace
            .iter()
            .chain(&updating)
            .chain(&remove)
            .chain(&restart)
            .cloned(),
    );
    loop {
        let before = pause.len();
        for requirement in &desired.recovery_requirements {
            let participants = recovery_participants(&desired, &requirement.subscriber);
            if !old.recovery_requirements.contains(requirement)
                || !participants.is_disjoint(&pause)
                || !participants.is_disjoint(&create)
            {
                pause.extend(participants);
            }
        }
        if pause.len() == before {
            break;
        }
    }
    pause.retain(|id| old_nodes.contains_key(id));
    restart.retain(|id| !remove.contains(id) && !replace.contains(id));
    if !drain.is_empty() {
        let mut boundary = drain.clone();
        dependent_closure(&old, &mut boundary);
        if boundary.iter().any(|id| {
            graph.observed().components.get(id).is_some_and(|state| {
                state
                    .failure
                    .as_ref()
                    .is_some_and(|error| error.phase == FailurePhase::Processing)
            })
        }) {
            return Err(topology(
                "cannot promise handled drain while a selected processing boundary has failed",
            ));
        }
        if old.components.iter().any(|node| {
            boundary.contains(node.descriptor.id())
                && node.completion == Some(crate::graph::ReactionCompletion::Accepted)
        }) {
            return Err(topology(
                "cannot promise handled drain through an acceptance-only reaction",
            ));
        }
    }
    desired.revision = GraphRevision(
        graph
            .snapshot
            .revision
            .0
            .checked_add(1)
            .ok_or_else(|| GraphError::internal("graph revision exhausted"))?,
    );
    let mut retired_reports = BTreeSet::new();
    for id in &replace {
        if let Some(reported) = graph.reported_resources.get(id) {
            retired_reports.extend(reported.iter().cloned());
            if let Some(resources) = desired.component_resources.get_mut(id) {
                resources.retain(|resource| !reported.contains(resource));
            }
        }
    }
    let retired_reports: BTreeSet<_> = retired_reports
        .into_iter()
        .filter(|id| {
            observation_resources.contains(id)
                && resource_users(&desired, id).is_empty()
                && !desired
                    .resource_dependencies
                    .values()
                    .any(|dependencies| dependencies.contains_key(id))
        })
        .collect();
    desired
        .resources
        .retain(|resource| !retired_reports.contains(&resource.id));
    desired
        .resource_configurations
        .retain(|id, _| !retired_reports.contains(id));
    desired
        .resource_dependencies
        .retain(|id, _| !retired_reports.contains(id));
    remove_resources.extend(retired_reports);
    let retained_resources: BTreeSet<_> = desired
        .resources
        .iter()
        .map(|resource| &resource.id)
        .collect();
    observation_resources.retain(|id| retained_resources.contains(id));
    validate_definition(&desired)?;
    let epochs = pause
        .iter()
        .map(|id| {
            let observed = &graph.observed().components[id];
            (id.clone(), (observed.generation, observed.operation))
        })
        .collect();
    Ok(ReconciliationPreview {
        revision: graph.snapshot.revision,
        desired,
        changes,
        create,
        replace,
        update: updating,
        remove,
        restart,
        first_input_starts,
        reactivate,
        pause,
        rebind,
        unbind,
        resources,
        remove_resources,
        observation_resources,
        drain,
        epochs,
        updates,
        delete_owned_resources: BTreeSet::new(),
        retried: retries.into_iter().map(|id| (id, 0)).collect(),
    })
}

pub(super) fn describe(
    desired: &DesiredTopology,
) -> GraphResult<(Vec<NodeSnapshot>, Vec<EdgeSnapshot>, Vec<usize>)> {
    desired.validate_component_identities()?;
    let mut ids = BTreeMap::new();
    let mut streams = BTreeSet::new();
    let mut nodes = Vec::new();
    for (index, node) in desired.components.iter().enumerate() {
        let id = node.descriptor.id();
        ids.insert(id.clone(), index);
        for port in node.descriptor.ports() {
            if port.direction() == PortDirection::Output {
                let Some(stream) = node.streams.get(port.id()) else {
                    continue;
                };
                if !streams.insert(stream.clone()) {
                    return Err(topology("duplicate output stream"));
                }
            } else if node.streams.contains_key(port.id()) {
                return Err(topology("input cannot bind a producer stream"));
            }
        }
        if node.streams.keys().any(|port| {
            !node
                .descriptor
                .ports()
                .iter()
                .any(|descriptor| descriptor.id() == port)
        }) {
            return Err(topology("stream binding names an undeclared port"));
        }
        nodes.push(NodeSnapshot {
            name: node.name.clone(),
            descriptor: node.descriptor.clone(),
            role: node.role,
            completion: node.completion,
            output_streams: node.streams.clone(),
            input_merge: node.input_merge,
        });
    }
    let mut unique = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    let mut edges = Vec::new();
    let mut multicast = BTreeMap::new();
    let mut multicast_subscribers = BTreeSet::new();
    for (index, edge) in desired.relationships.iter().enumerate() {
        if let DesiredPipe::Qos(config) = &edge.pipe {
            if multicast
                .get(&config.resource)
                .is_some_and(|(from, definition)| {
                    *from != &edge.definition.from || *definition != &config.definition
                })
                || !multicast_subscribers.insert((&config.resource, &config.subscriber))
            {
                return Err(topology("QoS multicast requires one producer, consistent declarations and distinct subscribers"));
            }
            multicast.insert(
                &config.resource,
                (&edge.definition.from, &config.definition),
            );
        }
        if !unique.insert(edge.definition.clone()) {
            return Err(topology("duplicate relationship"));
        }
        if !destinations.insert((
            edge.definition.from.clone(),
            edge.definition.to.component.clone(),
        )) {
            return Err(topology(
                "one producer output cannot feed multiple ports on the same component",
            ));
        }
        let (_, output) = resolve(&ids, &nodes, &edge.definition.from)?;
        if let DesiredPipe::Qos(config) = &edge.pipe {
            if nodes[ids[&edge.definition.from.component]]
                .output_streams
                .get(&edge.definition.from.port)
                != Some(&config.definition.stream)
            {
                return Err(topology(
                    "QoS channel stream differs from its producer output",
                ));
            }
        }
        let (to, input) = resolve(&ids, &nodes, &edge.definition.to)?;
        for component in [&edge.definition.from.component, &edge.definition.to.component] {
            let node = &nodes[ids[component]];
            crate::graph::engine::validate_role(&node.descriptor, node.role, node.completion)?;
        }
        let bootstrap = output.kind() == crate::graph::engine::PortKind::Bootstrap;
        if bootstrap
            && !matches!(
                edge.pipe,
                DesiredPipe::Bounded { .. }
                    | DesiredPipe::ByteBounded(_)
                    | DesiredPipe::External { .. }
            )
        {
            return Err(topology(
                "bootstrap relationships use a point-to-point pipe",
            ));
        }
        if !bootstrap
            && !nodes[ids[&edge.definition.from.component]]
                .output_streams
                .contains_key(&edge.definition.from.port)
        {
            return Err(topology(
                "connect an output only after binding its producer stream",
            ));
        }
        let capabilities = edge.pipe.capabilities()?;
        crate::graph::engine::validate_edge_contract(
            output,
            input,
            nodes[to].completion,
            &capabilities,
            &desired.requirements,
        )?;
        let resources = edge.pipe.resource_dependencies();
        for (id, role) in &resources {
            if !desired
                .resources
                .iter()
                .any(|resource| &resource.id == id && &resource.purpose == role)
            {
                return Err(topology(format!(
                    "edge {index} requires an undeclared or incompatible resource"
                )));
            }
        }
        edges.push(EdgeSnapshot {
            definition: edge.definition.clone(),
            capabilities,
            policy: edge.policy.clone(),
            resources,
            pipe: edge.pipe.clone(),
        });
    }
    for edge in &desired.boundary_relationships {
        if !unique.insert(edge.definition.clone()) {
            return Err(topology("duplicate bound/unbound relationship"));
        }
        if edge.policy.required_for_binding
            && !destinations.insert((
                edge.definition.from.clone(),
                edge.definition.to.component.clone(),
            ))
        {
            return Err(topology(
                "one producer output cannot feed multiple ports on the same component",
            ));
        }
        validate_unbound_relationship(edge, &ids, &nodes)?;
        for (id, role) in edge.pipe.resource_dependencies() {
            if !desired
                .resources
                .iter()
                .any(|resource| resource.id == id && resource.purpose == role)
            {
                return Err(topology(
                    "unbound relationship requires an undeclared or incompatible resource",
                ));
            }
        }
    }
    validate_bootstrap_relationships(&ids, &nodes, &edges)?;
    let order = crate::graph::engine::dependency_order(&ids, &edges, &desired.subscriptions)?;
    let mut resource_ids = BTreeSet::new();
    for resource in &desired.resources {
        if !resource_ids.insert(resource.id.clone()) {
            return Err(topology("duplicate resource"));
        }
        crate::graph::engine::validate_identifier("resource binding", &resource.binding)?;
    }
    crate::graph::engine::resources::construction_order(
        desired.resources.iter(),
        &desired.resource_dependencies,
    )?;
    Ok((nodes, edges, order))
}
