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
    RemoveComponents {
        selection: GraphSelection,
        policy: RemovalPolicy,
    },
    Bind(DesiredRelationship),
    Unbind {
        edge: EdgeDefinition,
        policy: RemovalPolicy,
    },
    RebindResource(ResourceId),
    RemoveResource {
        resource: ResourceId,
        policy: RemovalPolicy,
    },
    Restart(GraphSelection),
    Retry(GraphSelection),
    /// An open change goes back, with the topology from before it. Only the graph makes it.
    #[doc(hidden)]
    PutBack {
        /// The components that have the object from before the change, and keep it.
        stay: BTreeSet<ComponentId>,
        /// The components whose object goes before another one is built, because the one
        /// from before is gone.
        rebuild: BTreeSet<ComponentId>,
        /// The components that are to leave, and that stay for now. For their readers they have
        /// left.
        leaves: BTreeSet<ComponentId>,
    },
}

/// Immutable impact at one desired revision and set of construction/operation epochs.
/// Execution repeats preflight against actual bindings before changing anything.
#[derive(Debug, Clone)]
pub struct ReconciliationPreview {
    pub(super) revision: GraphRevision,
    pub(super) desired: DesiredTopology,
    pub(super) changes: Vec<DesiredMutation>,
    pub(super) create: BTreeSet<ComponentId>,
    /// The components whose object goes before the next one is built: a resource of it leaves
    /// or is replaced (P6), or the next one cannot be built beside it ([`is_built_beside`]).
    pub(super) replace: BTreeSet<ComponentId>,
    /// The components whose new object is built beside the one that they have (rule 35).
    pub(super) beside: BTreeSet<ComponentId>,
    /// The components in `replace` that begin again because they get other connections or
    /// other ports (K2, G6). For those in `beside` the plan of the update says it.
    pub(super) begins_again: BTreeSet<ComponentId>,
    pub(super) update: BTreeSet<ComponentId>,
    pub(super) remove: BTreeSet<ComponentId>,
    pub(super) restart: BTreeSet<ComponentId>,
    pub(super) pause: BTreeSet<ComponentId>,
    pub(super) rebind: BTreeSet<EdgeDefinition>,
    pub(super) unbind: BTreeSet<EdgeDefinition>,
    pub(super) resources: BTreeSet<ResourceId>,
    pub(super) remove_resources: BTreeSet<ResourceId>,
    pub(super) drain: BTreeSet<ComponentId>,
    pub(super) epochs: BTreeMap<ComponentId, (ComponentGeneration, OperationEpoch)>,
    pub(super) updates: BTreeMap<ComponentId, ComponentUpdateExecution>,
    pub(in crate::graph::engine::controller) delete_owned_resources: BTreeSet<ComponentId>,
    /// The components whose change says that it stops at once.
    at_once: BTreeSet<ComponentId>,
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
            && self.beside == other.beside
            && self.begins_again == other.begins_again
            && self.update == other.update
            && self.remove == other.remove
            && self.restart == other.restart
            && self.pause == other.pause
            && self.rebind == other.rebind
            && self.unbind == other.unbind
            && self.resources == other.resources
            && self.remove_resources == other.remove_resources
            && self.drain == other.drain
            && self.epochs == other.epochs
            && self.updates == other.updates
    }

    pub fn desired(&self) -> &DesiredTopology {
        &self.desired
    }
    pub fn created(&self) -> &BTreeSet<ComponentId> {
        &self.create
    }
    pub fn removed(&self) -> &BTreeSet<ComponentId> {
        &self.remove
    }
    pub(in crate::graph::engine::controller) fn beside(&self) -> &BTreeSet<ComponentId> {
        &self.beside
    }
    pub(in crate::graph::engine::controller) fn replaced(&self) -> &BTreeSet<ComponentId> {
        &self.replace
    }
    pub(in crate::graph::engine::controller) fn updated(&self) -> &BTreeSet<ComponentId> {
        &self.update
    }
    /// The components with a step in this plan.
    pub(in crate::graph::engine::controller) fn touched(
        &self,
    ) -> impl Iterator<Item = &ComponentId> {
        let sets = [&self.replace, &self.beside, &self.update, &self.remove, &self.restart];
        sets.into_iter().flatten()
    }
    pub(in crate::graph::engine::controller) fn update_of(
        &self,
        id: &ComponentId,
    ) -> Option<&ComponentUpdateExecution> {
        self.updates.get(id)
    }
    /// Takes what no second look at the graph gives: who asked for this plan said it.
    pub(super) fn takes_over(&mut self, supplied: Self) {
        self.delete_owned_resources = supplied.delete_owned_resources;
        self.retried = supplied.retried;
        self.at_once = supplied.at_once;
    }
    /// Says the components whose change stops at once. What the plan stops of them ends its
    /// work at once, and so does each reader that loses one of them, or an OUT port of one,
    /// with this plan (P5, P7). Everything else that the plan stops finishes its work first.
    pub(crate) fn stops_at_once(&mut self, components: BTreeSet<ComponentId>) {
        self.at_once = components;
    }
    /// Everything that this plan stops ends its work at once.
    pub(in crate::graph::engine::controller) fn stops_all_at_once(&mut self) {
        self.at_once = self.touched().cloned().collect();
    }
    /// Whether the component stops at once for the object that it gets beside its own.
    pub(super) fn is_cut_for_its_object(&self, id: &ComponentId) -> bool {
        self.at_once.contains(id)
    }
    /// Those of `stop`, which the plan stops, that end their work at once.
    pub(super) fn cut(&self, stop: &BTreeSet<ComponentId>) -> BTreeSet<ComponentId> {
        let lost = self.unbind.iter().filter(|edge| {
            let (sender, reader) = (&edge.from.component, &edge.to.component);
            // A reader that only gets another input does not lose the one before.
            let is_lost = self.remove.contains(sender) || self.restart.contains(reader);
            self.at_once.contains(sender) && is_lost
        });
        let readers: BTreeSet<_> = lost.map(|edge| &edge.to.component).collect();
        let cut = |id: &&ComponentId| self.at_once.contains(*id) || readers.contains(*id);
        stop.iter().filter(cut).cloned().collect()
    }
    /// The components that keep their object while a change is put back.
    pub(super) fn stay(&self) -> impl Iterator<Item = &ComponentId> {
        let changes = self.changes.iter();
        changes
            .flat_map(|change| match change {
                DesiredMutation::PutBack { stay, .. } => Some(stay),
                _ => None,
            })
            .flatten()
    }

    /// The members of the pause that this plan leaves as they are: a
    /// creation whose first connections the plan makes, and a deferred
    /// build that waits for a part (`ObservedComponent::build_deferred`),
    /// which has no object to pause.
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
                    .snapshot
                    .edges
                    .iter()
                    .any(|edge| &edge.definition == *definition)
            })
            .flat_map(|edge| [edge.from.component.clone(), edge.to.component.clone()])
            .collect();
        let existing_binding_changes: BTreeSet<_> = graph
            .snapshot
            .edges
            .iter()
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
                    && self
                        .desired
                        .components
                        .iter()
                        .any(|node| node.descriptor.id() == *id)
            })
            .cloned()
            .collect()
    }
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
) -> GraphResult<BTreeSet<ComponentId>> {
    if matches!(policy, RemovalPolicy::Cascade | RemovalPolicy::Drain) {
        dependent_closure(desired, &mut selected);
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
                    if !relationship.policy.orphan_permitted {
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
    desired
        .component_resources
        .retain(|id, _| !selected.contains(id));
    desired
        .component_plugins
        .retain(|id, _| !selected.contains(id));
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
    let mut drain = BTreeSet::new();
    let mut explicit_binds = BTreeSet::new();
    let mut stay = BTreeSet::new();
    let mut rebuild = BTreeSet::new();
    let mut to_leave = BTreeSet::new();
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
                    }
                }
                desired = target.clone();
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
            DesiredMutation::RemoveComponents { selection, policy } => {
                let removed =
                    remove_components(&mut desired, selected_ids(graph, selection)?, *policy)?;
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
                    )?;
                } else if *policy == RemovalPolicy::Drain && subscriber_declared {
                    drain.insert(edge.to.component.clone());
                }
            }
            DesiredMutation::RebindResource(id) => {
                if !desired.resources.iter().any(|resource| &resource.id == id) {
                    return Err(topology(format!("resource {id} was not declared")));
                }
                resources.insert(id.clone());
                desired.resource_configurations.remove(id);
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
                if !users.is_empty() {
                    if matches!(policy, RemovalPolicy::Cascade | RemovalPolicy::Drain) {
                        let removed = remove_components(&mut desired, users, *policy)?;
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
            DesiredMutation::PutBack {
                stay: these,
                rebuild: those,
                leaves,
            } => {
                stay.extend(these.iter().cloned());
                rebuild.extend(those.iter().cloned());
                to_leave.extend(leaves.iter().cloned());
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
                        && !(observed.is_failed_creation()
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
    // The bootstrap provider of these has left, or is there again: nothing of their own
    // changes (P5, K2).
    let follow_provider: BTreeSet<ComponentId> = {
        let [before, after] =
            [&old, &desired].map(|topology| crate::graph::engine::GraphOfChange {
                topology,
                awaiting: &topology.awaiting,
            });
        let ids = new_nodes.keys().filter(|id| graph.data_flow.has(id));
        ids.filter(|id| crate::graph::engine::follows_its_provider(before, after, id))
            .cloned()
            .collect()
    };
    let mut replace = BTreeSet::new();
    let mut pause = BTreeSet::new();
    let mut under_way = BTreeMap::new();
    for (id, node) in &new_nodes {
        let Some(old) = old_nodes.get(id) else {
            if updating.contains(id) {
                return Err(topology("cannot update an unconstructed component"));
            }
            continue;
        };
        let own_change = !follow_provider.contains(id) && !stay.contains(id);
        let structural = own_change
            && (node.descriptor != old.descriptor
                || node.role != old.role
                || node.completion != old.completion
                || node.streams != old.streams);
        let definition_changed = structural || own_change && node.construction != old.construction;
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
        let slot = graph.ids.get(id).map(|index| &graph.components[*index]);
        // The new object is under way, is there, or could not be built.
        let has_begun = expected_update.as_ref().is_some_and(|update| {
            slot.is_some_and(|slot| slot.is_switching_to(update) || slot.has_taken(update))
        });
        // The object refused it, and that was its end (U4). The store may not have the mark yet.
        let was_refused = !definition_changed
            && !forced.contains(id)
            && !retries.contains(id)
            && expected_update
                .as_ref()
                .is_some_and(|update| slot.is_some_and(|slot| slot.has_refused(update)));
        if applied_update || has_begun || was_refused {
            if let Some(update) = updates.remove(id).filter(|_| has_begun) {
                under_way.insert(id.clone(), update);
            }
        }
        if (definition_changed || forced.contains(id) || updating.contains(id))
            && live_update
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
            let component_type = graph
                .component_types
                .get(&current.implementation)
                .ok_or_else(|| topology("component updates require a registered component type"))?;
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
                // component by definition: its type is not asked.
                if forced.contains(id) && !definition_changed {
                    return Ok(Loss::Object);
                }
                let change = crate::graph::component_type::PlannedChange {
                    instance_id: &graph.execution_scope,
                    name: node.name.as_str(),
                    old: current,
                    new: proposed,
                    inputs_changed: false,
                };
                let planned = crate::graph::engine::plan_by_loss(component_type.as_ref(), &change);
                let loses = planned.map_err(validation)?;
                // A replacement never loses less than the type says.
                Ok(match forced.contains(id) {
                    true => loses.max(Loss::Object),
                    false => loses,
                })
            })?;
            updates.insert(
                id.clone(),
                ComponentUpdateExecution {
                    operation_id: uuid::Uuid::new_v4().to_string().into(),
                    plan: UpdatePlan::new(assessment, false),
                    current: Arc::new(current.clone()),
                    proposed: Arc::new(proposed.clone()),
                    require_confirmation: false,
                    loses_its_store: false,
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
            if !graph.component_types.contains_key(&proposed.implementation) {
                return Err(topology(
                    "the component type of an accepted update is not registered",
                ));
            }
            // The object that it has is not the one that this update was planned for.
            let has_other_settings = slot.is_some_and(|slot| slot.is_switching());
            // A Failed component does not take an update on its object (`needsNew` in
            // `spec/unit_change.qnt`).
            let has_failed =
                graph.observed().components[id].lifecycle == ComponentLifecycle::Failed;
            if update.plan.loses < Loss::Object
                && !reconstruct_failed_initialization
                && !has_other_settings
                && !has_failed
            {
                updating.insert(id.clone());
                if update.plan.restarts {
                    restart.insert(id.clone());
                }
            } else {
                updating.remove(id);
                forced.insert(id.clone());
            }
        }
        // A retry request builds a failed creation again whatever its
        // failure (`requestCreateAgain` in `spec/component_state.qnt`). So does a word of a
        // host: only that gives an update with the settings that the component has.
        if forced.contains(id)
            && !definition_changed
            && !updates.contains_key(id)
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
        if !graph.data_flow.has(id) && definition_changed {
            pause.insert(id.clone());
        }
    }
    let ports_of = |node: &DesiredComponent| match &node.construction {
        ComponentConstruction::Factory(specification) => {
            let component_type = graph.component_types.get(&specification.implementation)?;
            component_type.ports(specification).ok()
        }
        ComponentConstruction::External { .. } => None,
    };
    let ports_change = |id: &ComponentId| {
        let specification =
            |nodes: &BTreeMap<ComponentId, &DesiredComponent>| match &nodes.get(id)?.construction {
                ComponentConstruction::Factory(specification) => Some(specification.clone()),
                ComponentConstruction::External { .. } => None,
            };
        let (Some(old), Some(new)) = (specification(&old_nodes), specification(&new_nodes)) else {
            return false;
        };
        let component_type = graph.component_types.get(&new.implementation);
        // A component that waits for its bootstrap provider and gets it stays in the flow,
        // so its readers go on (T2, B3).
        let (flow, data_flow) = (new.descriptor.flow(), &graph.data_flow);
        let stays = follow_provider.contains(id) || data_flow.only_renames_provider(id, flow);
        component_type.is_some_and(|component_type| {
            crate::graph::engine::other_ports(component_type.as_ref(), &old, &new)
                || !stays && crate::graph::engine::ports_change(component_type.as_ref(), &old, &new)
        })
    };
    let other_ports: BTreeSet<ComponentId> = old_nodes
        .keys()
        .filter(|id| graph.data_flow.has(id) && ports_change(id))
        .cloned()
        .collect();
    // What the change takes away: a resource that leaves, or another one under its name.
    let had = |resource: &&ResourceId| old.resources.iter().any(|it| it.id == **resource);
    let gone: BTreeSet<ResourceId> = resources
        .iter()
        .chain(&remove_resources)
        .filter(had)
        .cloned()
        .collect();
    // The resources of the object that a component has. While it switches, the accepted
    // settings are not the ones of that object.
    let loses_a_resource = |id: &ComponentId| {
        if updates.get(id).is_some_and(|update| update.loses_its_store) {
            return true;
        }
        let slot = graph.ids.get(id).map(|index| &graph.components[*index]);
        match slot.and_then(|slot| slot.active_resources()) {
            Some(its) => !its.is_disjoint(&gone),
            None => gone
                .iter()
                .any(|resource| resource_users(&old, resource).contains(id)),
        }
    };
    // An object with other ports takes the place of the old one in one step, so the readers
    // keep theirs (P4, B7). Without an old object the component leaves the flow of a memory graph
    // and comes back, and a reader that has run gets another object for the connection to it. In a
    // logged graph it stays there (LG3).
    let can_be_beside = |id: &ComponentId| {
        let node = new_nodes.get(id);
        !loses_a_resource(id)
            && !rebuild.contains(id)
            && node.is_some_and(|node| is_built_beside(graph, node))
    };
    let edges = || {
        let edges = desired.relationships.iter().map(|edge| &edge.definition);
        edges.filter(|edge| graph.data_flow.has_run(&edge.to.component))
    };
    let mut comes_back: BTreeSet<ComponentId> = other_ports.clone();
    let all_stay = graph.data_flow.keeps_who_gets_another_place();
    comes_back.retain(|id| !all_stay && !can_be_beside(id));
    let mut follows: BTreeSet<ComponentId> = BTreeSet::new();
    loop {
        let readers = edges().filter(|edge| comes_back.contains(&edge.from.component));
        let readers = readers.map(|edge| &edge.to.component);
        let more: BTreeSet<_> = readers
            .filter(|id| !follows.contains(*id))
            .cloned()
            .collect();
        if more.is_empty() {
            break;
        }
        comes_back.extend(more.intersection(&other_ports).cloned());
        follows.extend(more);
    }
    // Nobody is paused for a connection. A reader that has run gets another object for
    // another set of them. One that has not run keeps its object, and is stopped as well when
    // a sender leaves: a start that goes on, or comes during the change, would run it without
    // that sender.
    let mut begins_again = BTreeSet::new();
    let mut loses_a_sender = BTreeSet::new();
    let leaves = |id: &ComponentId| remove.contains(id) || to_leave.contains(id);
    let observed = graph.observed();
    let is_built = |id: &ComponentId| {
        let node = observed.components.get(id);
        node.is_some_and(|node| node.realization == RealizationState::Created)
    };
    let now = crate::graph::engine::GraphOfChange {
        topology: &desired,
        awaiting: &desired.awaiting,
    };
    for id in new_nodes.keys() {
        let inputs = |relationships: &[DesiredRelationship]| -> BTreeSet<EdgeDefinition> {
            let edges = relationships.iter().map(|edge| &edge.definition);
            edges
                .filter(|edge| &edge.to.component == id)
                .cloned()
                .collect()
        };
        let (mut before, after) = (inputs(&old.relationships), inputs(&desired.relationships));
        if stay.contains(id) {
            // It keeps its object at a put-back. Only a connection that the change has made
            // already is another one for it.
            before.retain(|edge| graph.data_flow.has_input(edge));
            if before.is_subset(&after) || to_leave.contains(id) {
                continue;
            }
        }
        let names_it = |name: &str, port: &str| now.waits_for(id, name, Some(port));
        let unbound = inputs(&desired.boundary_relationships);
        // Its producer leaves, and the definition names it still.
        let absent = |edge: &EdgeDefinition| {
            let sender = old_nodes.get(&edge.from.component);
            let port = edge.from.port.as_str();
            leaves(&edge.from.component)
                && (unbound.contains(edge)
                    || sender.is_some_and(|sender| names_it(sender.name.as_str(), port)))
        };
        // Its producer loses the port with this change, and the reader names it still (P7).
        let loses_its_port = |edge: &EdgeDefinition| {
            let (sender, port) = (new_nodes.get(&edge.from.component), edge.from.port.as_str());
            let sender = sender.filter(|sender| names_it(sender.name.as_str(), port));
            !comes_back.contains(&edge.from.component)
                && sender.is_some_and(|sender| {
                    let ports = ports_of(sender);
                    ports.is_some_and(|ports| !has_out_port(&ports, port))
                })
        };
        // The producer that left is in the graph again (P5, T4), or the bootstrap provider,
        // which is no sender (K2).
        let provides = |edge: &EdgeDefinition| {
            let provider = &edge.from.component;
            let node = new_nodes.get(provider).or_else(|| old_nodes.get(provider));
            follow_provider.contains(id)
                && node.is_some_and(|node| node.role == ComponentRole::BootstrapProvider)
        };
        // So is one that the flow has still: its producer did not lose the port yet.
        let returns = |edge: &EdgeDefinition| {
            if graph.data_flow.has_input(edge) {
                return true;
            }
            let sender = new_nodes.get(&edge.from.component);
            sender.is_some_and(|sender| {
                let ports = ports_of(sender);
                ports.is_some_and(|ports| {
                    let name = sender.name.as_str();
                    graph.data_flow.comes_back(edge, name, &ports, leaves)
                })
            })
        };
        let returned: BTreeSet<_> = after
            .difference(&before)
            .filter(|edge| returns(edge))
            .collect();
        let replaced_by_it = |edge: &EdgeDefinition| {
            let same = |new: &EdgeDefinition| new.to == edge.to && new.from.port == edge.from.port;
            leaves(&edge.from.component) && returned.iter().any(|new| same(new))
        };
        let goes = |edge: &EdgeDefinition| {
            absent(edge) || provides(edge) || replaced_by_it(edge) || loses_its_port(edge)
        };
        let has_run = graph.data_flow.has_run(id);
        // The start of one that has not run can go on at a producer whose name another one gets.
        let loses =
            |edge: &EdgeDefinition| absent(edge) || !has_run && leaves(&edge.from.component);
        if before.difference(&after).any(loses) && (has_run || is_built(id)) {
            // It finishes what the producer had sent, and is stopped (P5, G5), whatever
            // becomes of its next object (`settle` in `spec/component_state.qnt`).
            loses_a_sender.insert(id.clone());
        }
        if !has_run {
            // It waited only for what the definition does not name any more, so it can start.
            let waited = graph.snapshot.awaiting.contains_key(id);
            let has_object = observed.components.get(id).is_some_and(|node| {
                matches!(
                    node.realization,
                    RealizationState::Created | RealizationState::Blocked
                )
            });
            if waited && !desired.awaiting.contains_key(id) && has_object {
                restart.insert(id.clone());
            }
            continue;
        }
        // A sender that was away already, and that the definition does not name any more.
        let in_ports = returned.iter().map(|edge| edge.to.port.as_str()).collect();
        let drops_one = graph
            .data_flow
            .drops_an_absent_sender(id, names_it, &in_ports);
        let other_set = after
            .iter()
            .any(|edge| !before.contains(edge) && !returned.contains(edge) && !provides(edge))
            || follows.contains(id)
            || drops_one
            || before.difference(&after).any(|edge| !goes(edge));
        if other_set {
            // Another set of connections is for another object (K2), which begins again.
            begins_again.insert(id.clone());
            updating.remove(id);
            replace.insert(id.clone());
        } else if before.difference(&after).any(goes) {
            loses_a_sender.insert(id.clone());
        }
    }
    restart.extend(loses_a_sender.iter().cloned());
    for id in &resources {
        // A resource that the graph did not have is no part of an object that takes its settings
        // in place: the graph reads the values for it (UF4).
        let is_new = !had(&id);
        let users = resource_users(&desired, id).into_iter();
        replace.extend(
            users.filter(|user| {
                old_nodes.contains_key(user) && !(is_new && updating.contains(user))
            }),
        );
    }
    for id in new_nodes.keys() {
        let Some(&index) = graph.ids.get(id) else {
            continue;
        };
        let slot = &graph.components[index];
        if slot.is_switching() && (loses_a_resource(id) || slot.stages_one_of(&gone)) {
            replace.insert(id.clone());
        }
    }
    if let Some(id) = updating
        .iter()
        .find(|id| replace.contains(*id) || remove.contains(*id))
    {
        return Err(topology(format!(
            "conflicting update and replacement/removal for {id}"
        )));
    }
    begins_again.extend(replace.intersection(&other_ports).cloned());
    // One that loses a resource is disposed before that is released (P6).
    let beside: BTreeSet<ComponentId> = replace
        .iter()
        .filter(|id| !follows.contains(*id) && can_be_beside(id))
        .cloned()
        .collect();
    replace.retain(|id| !beside.contains(id));
    // The store does not have the accepted update of these as complete yet: what is built next
    // completes it. So one that a person asks for has its ID too, or the graph would build
    // another object for the update after that.
    for (id, update) in under_way {
        if beside.contains(&id) || replace.contains(&id) {
            let next = updates.entry(id).or_insert_with(|| update.clone());
            next.operation_id = update.operation_id;
            next.require_confirmation = update.require_confirmation;
        }
    }
    for id in &beside {
        let loses = match begins_again.contains(id) {
            true => Loss::Data,
            false => Loss::Object,
        };
        if let Some(update) = updates.get_mut(id) {
            update.plan.loses = update.plan.loses.max(loses);
            continue;
        }
        // Its own settings do not change.
        if let ComponentConstruction::Factory(specification) = &new_nodes[id].construction {
            let specification = Arc::new(specification.clone());
            updates.insert(
                id.clone(),
                ComponentUpdateExecution {
                    operation_id: uuid::Uuid::new_v4().to_string().into(),
                    plan: UpdatePlan::new(loses, false),
                    current: specification.clone(),
                    proposed: specification,
                    require_confirmation: false,
                    loses_its_store: false,
                },
            );
        }
    }
    begins_again.retain(|id| replace.contains(id));
    // One that gets its new object beside the old one goes on until then, but not without a
    // sender that it names.
    restart.retain(|id| {
        !remove.contains(id)
            && !replace.contains(id)
            && (!beside.contains(id) || loses_a_sender.contains(id))
    });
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
    let unbind: BTreeSet<_> = old_edges
        .keys()
        .filter(|edge| !new_edges.contains_key(*edge))
        .cloned()
        .collect();
    let mut rebind = BTreeSet::new();
    for (edge, description) in &new_edges {
        let rebound = old_edges
            .get(edge)
            .is_none_or(|old| old.policy.initial_state != description.policy.initial_state);
        let missing_binding = graph
            .observed()
            .relationships
            .get(edge)
            .is_some_and(|observed| observed.binding != BindingState::Bound);
        if rebound
            || explicit_binds.contains(edge)
            || comes_back.contains(&edge.from.component)
            || missing_binding
        {
            rebind.insert(edge.clone());
        }
    }
    pause.extend(
        replace
            .iter()
            .chain(updating.iter().filter(|id| !graph.data_flow.has(id)))
            .chain(&remove)
            .chain(&restart)
            .cloned(),
    );
    pause.retain(|id| old_nodes.contains_key(id));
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
        beside,
        begins_again,
        update: updating,
        remove,
        restart,
        pause,
        rebind,
        unbind,
        resources,
        remove_resources,
        drain,
        epochs,
        updates,
        delete_owned_resources: BTreeSet::new(),
        at_once: BTreeSet::new(),
        retried: retries.into_iter().map(|id| (id, 0)).collect(),
    })
}

/// Whether the new object of the component is built beside the one that it has: it has one,
/// with the same role, and the plugin of the new one is there. What else the new settings
/// need can be absent: the object that it has goes on, and the new one is built when that is
/// there (rules 43, 50 and 59).
fn is_built_beside(graph: &Graph, node: &DesiredComponent) -> bool {
    let id = node.descriptor.id();
    let Some(&index) = graph.ids.get(id) else {
        return false;
    };
    let slot = &graph.components[index];
    let observed = graph.observed();
    let has_object = slot.is_constructed()
        && matches!(
            observed.components[id].realization,
            RealizationState::Created | RealizationState::Blocked
        )
        && match slot.take() {
            Ok(lease) => lease.initialized && !lease.disposal_started,
            Err(_) => true,
        };
    let ComponentConstruction::Factory(specification) = &node.construction else {
        return false;
    };
    has_object
        && graph
            .component_types
            .contains_key(&specification.implementation)
        && graph.data_flow.has(id)
        && graph.nodes[index].role == node.role
}

pub(super) fn describe(
    desired: &DesiredTopology,
) -> GraphResult<(Vec<NodeSnapshot>, Vec<DesiredRelationship>, Vec<usize>)> {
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
        });
    }
    let mut unique = BTreeSet::new();
    let mut destinations = BTreeSet::new();
    for edge in &desired.relationships {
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
        let (_, input) = resolve(&ids, &nodes, &edge.definition.to)?;
        for component in [&edge.definition.from.component, &edge.definition.to.component] {
            let node = &nodes[ids[component]];
            crate::graph::engine::validate_role(&node.descriptor, node.role, node.completion)?;
        }
        let bootstrap = output.kind() == crate::graph::engine::PortKind::Bootstrap;
        if !bootstrap
            && !nodes[ids[&edge.definition.from.component]]
                .output_streams
                .contains_key(&edge.definition.from.port)
        {
            return Err(topology(
                "connect an output only after binding its producer stream",
            ));
        }
        crate::graph::validate_connection(output, input)?;
    }
    for edge in &desired.boundary_relationships {
        if !unique.insert(edge.definition.clone()) {
            return Err(topology("duplicate bound/unbound relationship"));
        }
        if !edge.policy.orphan_permitted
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
    }
    let edges = desired.relationships.clone();
    validate_bootstrap_relationships(&ids, &nodes, &edges)?;
    let order = crate::graph::engine::dependency_order(&ids, &edges)?;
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
