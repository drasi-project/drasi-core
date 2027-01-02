// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configurations of an open change. Nothing here looks at an object: each function says
//! for configurations alone what the graph has, what it gets, and what the change leaves.
//!
//! An earlier change can go on while this one is prepared. What this one changes waits for its
//! end ([`Configurations::is_its_own`]), and what it leaves comes with the earlier one. So the
//! configuration from before the change follows what the graph has carried out, and the target
//! is made again from it.

use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{
    engine::{DesiredComponent, DesiredRelationship, DesiredTopology},
    AwaitedPart, ComponentId, EdgeDefinition, GraphError, GraphResult, ResourceId,
};

#[cfg_attr(test, derive(Clone))]
pub(super) struct Configurations {
    /// The accepted configuration from before the change. The graph does not have all of it
    /// while an earlier change goes on.
    accepted: DesiredTopology,
    /// The configuration of the change.
    desired: DesiredTopology,
    /// What the driver gave the graph last, and what it accepted: these parts are its own.
    given: DesiredTopology,
    /// What the graph has without the parts that only the change has brought.
    before: DesiredTopology,
    /// What the graph gets with the apply: the change, with all that it removes. That goes only
    /// after the end (rule 34).
    target: DesiredTopology,
    /// The change gives a component the name of one that an earlier change removes, and that has
    /// not left. The target has both then, and no graph can have that (T3).
    waits_for_a_name: bool,
}

impl Configurations {
    /// The change from `accepted` to `desired` opens in the graph that has `current`, and that
    /// was given `given` last. `planned` are the components that have an update in the change.
    ///
    /// # Errors
    ///
    /// Returns an error when `desired` is no valid configuration for the graph.
    pub(super) fn open(
        current: DesiredTopology,
        mut given: DesiredTopology,
        accepted: DesiredTopology,
        desired: DesiredTopology,
        planned: &BTreeSet<ComponentId>,
    ) -> GraphResult<Self> {
        given.components.extend(accepted.components.iter().cloned());
        given.resources.extend(accepted.resources.iter().cloned());
        let edges = accepted.relationships.iter();
        given.relationships.extend(edges.cloned());
        let edges = accepted.boundary_relationships.iter();
        given.boundary_relationships.extend(edges.cloned());
        let mut configurations = Self {
            accepted,
            desired,
            given,
            target: current.clone(),
            before: current,
            waits_for_a_name: false,
        };
        configurations.makes_the_target(planned)?;
        Ok(configurations)
    }

    pub(super) fn before(&self) -> &DesiredTopology {
        &self.before
    }

    pub(super) fn target(&self) -> &DesiredTopology {
        &self.target
    }

    /// Whether the change has to do with the component, and does not remove it.
    pub(super) fn brings(&self, id: &ComponentId, planned: &BTreeSet<ComponentId>) -> bool {
        self.desired.has_component(id) && self.is_its_own(id, planned)
    }

    /// The components that the change adds to what the graph has. One whose name another
    /// component has still is not among them before that one has left (T3).
    pub(super) fn added(&self) -> BTreeSet<ComponentId> {
        let before = &self.before.components;
        let names: BTreeSet<_> = before.iter().map(|node| &node.name).collect();
        let nodes = self.target.components.iter();
        let nodes = nodes.filter(|node| !self.before.has_component(node.descriptor.id()));
        let nodes = nodes.filter(|node| !names.contains(&node.name));
        nodes.map(|node| node.descriptor.id().clone()).collect()
    }

    pub(super) fn waits_for_a_name(&self) -> bool {
        self.waits_for_a_name
    }

    /// Whether only the change adds the component. Another one of that ID that the accepted
    /// configuration has keeps its data when the change goes back (P10).
    pub(super) fn is_new(&self, id: &ComponentId) -> bool {
        !self.accepted.has_component(id)
    }

    /// The components that the graph has and that get something else with the apply.
    pub(super) fn changed(&self) -> BTreeSet<ComponentId> {
        let differs = |node: &&DesiredComponent| {
            let id = node.descriptor.id();
            component(&self.before, id).is_some_and(|before| {
                node.construction != before.construction
                    || node.descriptor != before.descriptor
                    || node.streams != before.streams
                    || reads(&self.target, id) != reads(&self.before, id)
            })
        };
        let changed = self.target.components.iter().filter(differs);
        changed.map(|node| node.descriptor.id().clone()).collect()
    }

    /// Whether the change has to do with the component (`changedBy`): an earlier change does
    /// not reach it before the end.
    fn is_its_own(&self, id: &ComponentId, planned: &BTreeSet<ComponentId>) -> bool {
        planned.contains(id)
            || component(&self.accepted, id) != component(&self.desired, id)
            || reads(&self.accepted, id) != reads(&self.desired, id)
    }

    /// The change lays what it changes over `before`. What an earlier change gives, and this
    /// one leaves, is as the graph has it, or comes with the earlier one.
    fn makes_the_target(&mut self, planned: &BTreeSet<ComponentId>) -> GraphResult<()> {
        let (before, desired) = (&self.before, &self.desired);
        let whole = crate::management::compose_definition(before.clone(), &self.given, desired);
        let mut whole = whole
            .map_err(|error| GraphError::topology_cause("cannot compose the change", error))?;
        let ids = desired.components.iter().map(|node| node.descriptor.id());
        let left = ids.filter(|id| !self.is_its_own(id, planned)).cloned();
        let (left, later): (BTreeSet<_>, BTreeSet<_>) =
            left.partition(|id| before.has_component(id));
        whole.leaves_as_they_are(before, &left);
        whole.holds_back(&later);
        for resource in &desired.resources {
            let id = &resource.id;
            if !self.accepted.has_as(desired, id) {
                continue;
            }
            if has_resource(before, id) {
                puts_the_resource(&mut whole, before, id);
            } else if whole.component_resource_users(id).is_empty() {
                takes_the_resource_out(&mut whole, id);
            }
        }
        self.target = with_what_leaves(before, whole);
        let mut names = BTreeSet::new();
        let mut nodes = self.target.components.iter();
        self.waits_for_a_name = !nodes.all(|node| names.insert(&node.name));
        Ok(())
    }

    /// `current`, what the graph has, after a pass from `previous` to `desired` of an earlier
    /// change. What the open change has to do with stays as the graph has it, and so do its
    /// resources. A removal of the earlier change goes on.
    ///
    /// `is_between`: from the apply on the graph has what this change brought, and until the end
    /// such a pass only tries again what has failed.
    pub(super) fn after_a_pass(
        &self,
        current: &DesiredTopology,
        [previous, desired]: [&DesiredTopology; 2],
        planned: &BTreeSet<ComponentId>,
        is_between: bool,
    ) -> DesiredTopology {
        if is_between {
            return current.clone();
        }
        let mut next = with_the_difference(current.clone(), previous, desired);
        let nodes = current.components.iter().chain(&next.components);
        let ids: BTreeSet<_> = nodes.map(|node| node.descriptor.id().clone()).collect();
        // Also one that the configuration has again, and that leaves first.
        let is_removed =
            |id: &ComponentId| !desired.has_component(id) && self.before.has_component(id);
        let its_own = ids.into_iter();
        let its_own = its_own.filter(|id| self.is_its_own(id, planned) && !is_removed(id));
        let (stay, new) = its_own.partition(|id| self.before.has_component(id));
        next.leaves_as_they_are(current, &stay);
        // Their nodes are there already, and wait for this change. Nothing else reads them yet.
        next.holds_back(&new);
        next.keeps(current, &new);
        for resource in &self.desired.resources {
            if !has_resource(&next, &resource.id) {
                puts_the_resource(&mut next, current, &resource.id);
            }
        }
        next
    }

    /// Such a pass has made the graph of `was` what it is now.
    ///
    /// # Errors
    ///
    /// Returns an error when the change does not fit any more.
    pub(super) fn follows(
        &mut self,
        [was, is]: [&DesiredTopology; 2],
        [previous, desired]: [&DesiredTopology; 2],
        planned: &BTreeSet<ComponentId>,
    ) -> GraphResult<()> {
        let mut before = with_the_difference(self.before.clone(), was, is);
        // The graph can have a resource only for the open change. What the earlier one brings
        // can be there already for that reason.
        for resource in before.resources.clone() {
            let id = &resource.id;
            let mut ours = [previous, &self.desired].into_iter();
            if ours.any(|it| has_resource(it, id))
                && !has_resource(desired, id)
                && before.component_resource_users(id).is_empty()
            {
                takes_the_resource_out(&mut before, id);
            }
        }
        for resource in &desired.resources {
            let id = &resource.id;
            if !has_resource(&before, id) && is.has_as(desired, id) {
                puts_the_resource(&mut before, is, id);
            }
        }
        self.before = before;
        self.makes_the_target(planned)
    }
}

fn has_resource(topology: &DesiredTopology, id: &ResourceId) -> bool {
    topology.resources.iter().any(|it| it.id == *id)
}

fn takes_the_resource_out(topology: &mut DesiredTopology, id: &ResourceId) {
    topology.resources.retain(|it| it.id != *id);
    topology.resource_configurations.remove(id);
    topology.resource_dependencies.remove(id);
}

/// The resource of `from`, in the place of the one of `topology`. Without it that one stays.
fn puts_the_resource(topology: &mut DesiredTopology, from: &DesiredTopology, id: &ResourceId) {
    let Some(resource) = from.resources.iter().find(|it| it.id == *id) else {
        return;
    };
    takes_the_resource_out(topology, id);
    topology.resources.push(resource.clone());
    let configuration = from.resource_configurations.get(id);
    let configuration = configuration.map(|it| (id.clone(), it.clone()));
    topology.resource_configurations.extend(configuration);
    let dependencies = from.resource_dependencies.get(id);
    let dependencies = dependencies.map(|it| (id.clone(), it.clone()));
    topology.resource_dependencies.extend(dependencies);
}

pub(super) fn component<'a>(
    topology: &'a DesiredTopology,
    id: &ComponentId,
) -> Option<&'a DesiredComponent> {
    let mut components = topology.components.iter();
    components.find(|node| node.descriptor.id() == id)
}

/// What the component reads: its connections, and the parts that it waits for.
fn reads<'a>(
    topology: &'a DesiredTopology,
    id: &ComponentId,
) -> (
    BTreeSet<&'a EdgeDefinition>,
    Option<&'a BTreeSet<AwaitedPart>>,
) {
    let waits = topology.awaiting.get(id).filter(|parts| !parts.is_empty());
    (inputs_of(topology, id), waits)
}

pub(super) fn inputs_of<'a>(
    topology: &'a DesiredTopology,
    id: &ComponentId,
) -> BTreeSet<&'a EdgeDefinition> {
    let edges = topology.relationships.iter().map(|edge| &edge.definition);
    edges.filter(|edge| &edge.to.component == id).collect()
}

/// The change of one keyed part: what `previous` and `desired` say of it, laid over `current`.
fn lays_over<K: Ord + Clone, V: Clone + PartialEq>(
    current: &mut BTreeMap<K, V>,
    previous: &BTreeMap<K, V>,
    desired: &BTreeMap<K, V>,
) {
    for key in previous.keys() {
        if !desired.contains_key(key) {
            current.remove(key);
        }
    }
    for (key, value) in desired {
        if previous.get(key) != Some(value) {
            current.insert(key.clone(), value.clone());
        }
    }
}

/// `current` with what differs between `previous` and `desired`, and nothing else: while a
/// change is open the graph has more than the configuration that the driver works with.
fn with_the_difference(
    mut current: DesiredTopology,
    previous: &DesiredTopology,
    desired: &DesiredTopology,
) -> DesiredTopology {
    let of = |id: &ComponentId, topology: &DesiredTopology| component(topology, id).cloned();
    let ids = previous.components.iter().chain(&desired.components);
    let ids: BTreeSet<_> = ids.map(|node| node.descriptor.id().clone()).collect();
    for id in ids {
        let (before, after) = (of(&id, previous), of(&id, desired));
        if before != after {
            current.components.retain(|it| it.descriptor.id() != &id);
            current.components.extend(after);
        }
    }
    let ids = previous.resources.iter().chain(&desired.resources);
    let ids: BTreeSet<_> = ids.map(|resource| resource.id.clone()).collect();
    for id in ids {
        let its = |topology: &DesiredTopology| {
            let mut resources = topology.resources.iter();
            resources.find(|resource| resource.id == id).cloned()
        };
        let (before, after) = (its(previous), its(desired));
        if before != after {
            current.resources.retain(|resource| resource.id != id);
            current.resources.extend(after);
        }
    }
    type Edges = fn(&mut DesiredTopology) -> &mut Vec<DesiredRelationship>;
    let kinds: [Edges; 2] = [|it| &mut it.relationships, |it| &mut it.boundary_relationships];
    let (mut previous, mut desired) = (previous.clone(), desired.clone());
    for edges in kinds {
        let (before, after) = (edges(&mut previous).clone(), edges(&mut desired).clone());
        let its = edges(&mut current);
        its.retain(|edge| !before.contains(edge) || after.contains(edge));
        let new = after.into_iter().filter(|edge| !before.contains(edge));
        for edge in new {
            if !its.contains(&edge) {
                its.push(edge);
            }
        }
    }
    lays_over(
        &mut current.resource_configurations,
        &previous.resource_configurations,
        &desired.resource_configurations,
    );
    lays_over(
        &mut current.resource_dependencies,
        &previous.resource_dependencies,
        &desired.resource_dependencies,
    );
    lays_over(
        &mut current.component_resources,
        &previous.component_resources,
        &desired.component_resources,
    );
    lays_over(
        &mut current.component_plugins,
        &previous.component_plugins,
        &desired.component_plugins,
    );
    lays_over(&mut current.awaiting, &previous.awaiting, &desired.awaiting);
    lays_over(
        &mut current.beginnings,
        &previous.beginnings,
        &desired.beginnings,
    );
    current
}

/// `whole`, the configuration after the change, with all that the change removes. A reader
/// that still names a producer which leaves keeps it, and so waits for nothing yet.
fn with_what_leaves(current: &DesiredTopology, mut whole: DesiredTopology) -> DesiredTopology {
    let after = whole.clone();
    let leaves: BTreeMap<_, _> = current
        .components
        .iter()
        .map(|node| (node.descriptor.id(), node))
        .filter(|(id, _)| component(&after, id).is_none())
        .collect();
    // These have nothing of their own in the change: their bootstrap provider leaves.
    let [then, now] = [current, &after].map(|topology| crate::graph::engine::GraphOfChange {
        topology,
        awaiting: &topology.awaiting,
    });
    for node in &mut whole.components {
        let id = node.descriptor.id().clone();
        if crate::graph::engine::follows_its_provider(then, now, &id) {
            if let Some(before) = component(current, &id) {
                *node = before.clone();
            }
        }
    }
    let waits = |edge: &EdgeDefinition| {
        let (sender, port) = (leaves.get(&edge.from.component), edge.from.port.as_str());
        sender.is_some_and(|sender| {
            now.waits_for(&edge.to.component, sender.name.as_str(), Some(port))
        })
    };
    for edge in &current.relationships {
        let (from, to) = (
            &edge.definition.from.component,
            &edge.definition.to.component,
        );
        let goes_on = leaves.contains_key(to)
            || leaves.contains_key(from)
                && (waits(&edge.definition)
                    || after
                        .boundary_relationships
                        .iter()
                        .any(|it| it.definition == edge.definition));
        if goes_on && !whole.relationships.contains(edge) {
            whole.relationships.push(edge.clone());
            let unbound = &mut whole.boundary_relationships;
            unbound.retain(|it| it.definition != edge.definition);
            if let (Some(sender), Some(parts)) = (leaves.get(from), whole.awaiting.get_mut(to)) {
                let port = Some(edge.definition.from.port.as_str());
                parts.retain(|part| {
                    let name_of = |id: &ComponentId| component(&after, id).map(|node| &node.name);
                    let awaited = part.by_name(name_of);
                    awaited.is_none_or(|it| !it.is(sender.name.as_str(), port))
                });
            }
        }
    }
    whole.awaiting.retain(|_, parts| !parts.is_empty());
    for (id, node) in leaves {
        whole.components.push(node.clone());
        let its = &current.component_resources;
        let its = its.get(id).map(|its| (id.clone(), its.clone()));
        whole.component_resources.extend(its);
        let plugin = current.component_plugins.get(id);
        let plugin = plugin.map(|plugin| (id.clone(), plugin.clone()));
        whole.component_plugins.extend(plugin);
        let parts = current.awaiting.get(id);
        let parts = parts.map(|parts| (id.clone(), parts.clone()));
        whole.awaiting.extend(parts);
        let beginning = current.beginnings.get(id);
        let beginning = beginning.map(|beginning| (id.clone(), beginning.clone()));
        whole.beginnings.extend(beginning);
    }
    for resource in &current.resources {
        if !has_resource(&whole, &resource.id) {
            puts_the_resource(&mut whole, current, &resource.id);
        }
    }
    whole
}

/// The resources of `from`, all of them, in the place of those of `topology`.
pub(super) fn takes_the_resources(topology: &mut DesiredTopology, from: &DesiredTopology) {
    topology.resources.clone_from(&from.resources);
    topology
        .resource_configurations
        .clone_from(&from.resource_configurations);
    topology
        .resource_dependencies
        .clone_from(&from.resource_dependencies);
}

/// `current` with the components `added` of `target`, which wait for the change, and with the
/// resources of `target`.
pub(super) fn with_the_parts(
    current: &DesiredTopology,
    target: &DesiredTopology,
    added: &BTreeSet<ComponentId>,
) -> DesiredTopology {
    let mut with = current.clone();
    takes_the_resources(&mut with, target);
    for node in &target.components {
        let id = node.descriptor.id();
        if !added.contains(id) {
            continue;
        }
        with.components.push(node.clone());
        if let Some(resources) = target.component_resources.get(id) {
            let its = &mut with.component_resources;
            its.insert(id.clone(), resources.clone());
        }
        if let Some(beginning) = target.beginnings.get(id) {
            with.beginnings.insert(id.clone(), beginning.clone());
        }
    }
    with
}

#[cfg(test)]
mod tests;
