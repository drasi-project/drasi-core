// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Predictable component IDs (7.2; decided 10 December 2026).
//!
//! With [`super::super::HostFacts::predictable_component_ids`], a new
//! component without an `id` gets an ID derived from what makes it the same
//! component: the instance ID, its name, its kind, its entry with the settings
//! resolved, the IDs of its producers and the name and kind of each store it is
//! bound to. Feedback and control connections are left
//! out, so the derivation is not recursive.
//!
//! The compile runs in passes, in dependency order. Each pass gives every new
//! component whose ID is not derived yet a placeholder named after it, which
//! every run gives alike, and the others the IDs derived so far. It derives
//! the IDs of the new components whose producers have their own IDs in it,
//! so an ID is the same whether a producer is new in the same change or was
//! there before. A last pass compiles with every ID.

use std::collections::{BTreeMap, BTreeSet};

use super::super::error::Location;
use super::super::{ComponentEntry, DefinitionIssue, GraphDefinition, ResourceRole, RoleSection};
use super::CompileContext;
use crate::graph::{self as g};
use crate::management::{DesiredInstance, ResourceOrigin};

/// The first pass's ID of the new component `name`.
pub(super) fn placeholder_id(instance_id: &str, name: &str) -> g::ComponentId {
    g::ComponentId::predictable([
        ("placeholder", "drasi.predictable-id.first-pass"),
        ("instance", instance_id),
        ("name", name),
    ])
}

/// The facts a predictable ID is derived from, besides the producers' IDs.
#[derive(Debug, Clone)]
pub(crate) struct IdFacts<'a> {
    pub(crate) instance_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) kind: &'a str,
    /// The digest of its entry ([`entry_digest`]).
    pub(crate) entry: &'a drasi_contracts::Fingerprint,
    /// The name and kind of each store the component is bound to.
    pub(crate) stores: &'a BTreeSet<(String, String)>,
    /// The name of each producer and bootstrap provider it waits for, as
    /// written: a part that has no ID yet. Its ID is derived once, when it
    /// is added, and never again: the part's arrival does not change it.
    pub(crate) awaits: &'a BTreeSet<String>,
}

/// The predictable ID of a component with `facts`, whose producers (feedback
/// and control connections left out) have the IDs `producers`.
pub(crate) fn predictable_id(facts: &IdFacts<'_>, producers: &BTreeSet<String>) -> g::ComponentId {
    let stores: Vec<String> = facts
        .stores
        .iter()
        .map(|(name, kind)| format!("{name}\u{0}{kind}"))
        .collect();
    let mut fields = vec![
        ("instance", facts.instance_id),
        ("name", facts.name),
        ("kind", facts.kind),
        ("entry", facts.entry.as_str()),
    ];
    fields.extend(producers.iter().map(|id| ("producer", id.as_str())));
    fields.extend(stores.iter().map(|store| ("store", store.as_str())));
    fields.extend(facts.awaits.iter().map(|name| ("awaits", name.as_str())));
    g::ComponentId::predictable(fields)
}

/// The digest of an entry with its settings resolved: all of it except `description` and
/// `autoStart`, which do not change the component, and `id`, `inputs` and `bootstrap`, because
/// the IDs of the producers are a fact of their own.
fn entry_digest(entry: &ComponentEntry) -> drasi_contracts::Fingerprint {
    let mut value = serde_json::to_value(entry).unwrap_or_default();
    if let Some(members) = value.as_object_mut() {
        for omitted in ["description", "autoStart", "id", "inputs", "bootstrap"] {
            members.remove(omitted);
        }
    }
    drasi_contracts::Fingerprint::of(1, &value)
}

/// Derives, from the pass `pass` of `definition` (settings resolved), the
/// predictable IDs of the components of `pending`, which have placeholders
/// in it, whose producers (feedback connections left out) have their own
/// IDs in it. There is one at least, as producers form no cycle outside a
/// strongly connected component. Refuses an ID that another component has
/// or that an entry writes as its `id`.
pub(super) fn derive(
    pass: &DesiredInstance,
    definition: &GraphDefinition,
    pending: &BTreeSet<String>,
    context: &CompileContext<'_>,
) -> Result<BTreeMap<String, g::ComponentId>, Vec<DefinitionIssue>> {
    let topology = &pass.topology;
    let by_name: BTreeMap<&str, &g::DesiredComponent> = topology
        .components
        .iter()
        .map(|component| (component.name.as_str(), component))
        .collect();
    // A generated component stands for the component it was generated for.
    let owner = |id: &g::ComponentId| -> g::ComponentId {
        let mut id = id.clone();
        while let Some(origin) = pass.configuration.origin(&id) {
            if origin.component == id {
                break;
            }
            id = origin.component.clone();
        }
        id
    };
    let edges: BTreeSet<(g::ComponentId, g::ComponentId)> = topology
        .relationships
        .iter()
        .chain(&topology.boundary_relationships)
        .map(|edge| {
            (
                owner(&edge.definition.from.component),
                owner(&edge.definition.to.component),
            )
        })
        .filter(|(from, to)| from != to)
        .collect();
    let components = strongly_connected(
        topology
            .components
            .iter()
            .map(|component| component.descriptor.id().clone())
            .collect(),
        &edges,
    );
    let placeholders: BTreeMap<g::ComponentId, &str> = pending
        .iter()
        .filter_map(|name| {
            by_name
                .get(name.as_str())
                .map(|component| (component.descriptor.id().clone(), name.as_str()))
        })
        .collect();
    let mut derived: BTreeMap<g::ComponentId, g::ComponentId> = BTreeMap::new();
    for (placeholder, name) in &placeholders {
        let scc = components.get(placeholder);
        // A producer with a placeholder: a later pass derives this one.
        let producers: Option<BTreeSet<String>> = edges
            .iter()
            .filter(|(from, to)| to == placeholder && components.get(from) != scc)
            .map(|(from, _)| (!placeholders.contains_key(from)).then(|| from.to_string()))
            .collect();
        if let Some(id) = producers.and_then(|producers| {
            derive_one(pass, definition, context, placeholder, name, &producers)
        }) {
            derived.insert(placeholder.clone(), id);
        }
    }
    let mut assigned = BTreeMap::new();
    let mut issues = Vec::new();
    // An ID another component has: one this compile keeps or an entry
    // writes, or one the instance has.
    let mut taken: BTreeMap<g::ComponentId, String> = topology
        .components
        .iter()
        .filter(|component| !placeholders.contains_key(component.descriptor.id()))
        .map(|component| {
            (
                component.descriptor.id().clone(),
                component.name.to_string(),
            )
        })
        .collect();
    if let Some(current) = context.current {
        for component in &current.topology.components {
            taken
                .entry(component.descriptor.id().clone())
                .or_insert_with(|| component.name.to_string());
        }
    }
    for (placeholder, name) in &placeholders {
        let Some(id) = derived.get(placeholder) else {
            continue;
        };
        if let Some(other) = taken.get(id).filter(|other| other.as_str() != *name) {
            issues.push(DefinitionIssue::new(
                location(definition, name).as_str(),
                format!(
                    "the predictable ID of `{name}` is {id}, which `{other}` has; IDs are unique \
                     in an instance: give `{name}` an `id`, or remove the `id` `{other}` writes"
                ),
            ));
            continue;
        }
        taken.insert(id.clone(), (*name).to_owned());
        assigned.insert((*name).to_owned(), id.clone());
    }
    if issues.is_empty() {
        Ok(assigned)
    } else {
        Err(issues)
    }
}

/// The predictable ID of the new component `name`, with the placeholder
/// `placeholder` in `pass`, whose producers have the IDs `producers`.
fn derive_one(
    pass: &DesiredInstance,
    definition: &GraphDefinition,
    context: &CompileContext<'_>,
    placeholder: &g::ComponentId,
    name: &str,
    producers: &BTreeSet<String>,
) -> Option<g::ComponentId> {
    let component = pass
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == placeholder)?;
    let entry = RoleSection::ALL
        .iter()
        .find_map(|section| definition.section(*section).get(name))?;
    let stores = bound_stores(pass, component);
    let awaits: BTreeSet<String> = pass
        .configuration
        .components
        .get(placeholder)
        .into_iter()
        .flat_map(|record| {
            record
                .awaiting
                .inputs
                .iter()
                .map(|input| {
                    // A producer that is present is kept by an ID, which may still be a
                    // placeholder.
                    let mut components = pass.topology.components.iter();
                    let present = input.producer.as_ref().and_then(|id| {
                        components.find(|component| component.descriptor.id() == id)
                    });
                    present.map_or_else(
                        || input.entry.from().to_owned(),
                        |producer| producer.name.to_string(),
                    )
                })
                .chain(
                    record
                        .awaiting
                        .bootstrap
                        .iter()
                        .map(|provider| provider.provider.clone()),
                )
        })
        .collect();
    Some(predictable_id(
        &IdFacts {
            instance_id: context.instance_id,
            name,
            kind: &entry.kind,
            entry: &entry_digest(entry),
            stores: &stores,
            awaits: &awaits,
        },
        producers,
    ))
}

/// The name and kind of each declared store `component`'s bound resources
/// are kept in.
fn bound_stores(
    desired: &DesiredInstance,
    component: &g::DesiredComponent,
) -> BTreeSet<(String, String)> {
    let g::ComponentConstruction::Factory(specification) = &component.construction else {
        return BTreeSet::new();
    };
    let mut pending: Vec<&g::ResourceId> = specification.dependencies.values().flatten().collect();
    let mut seen = BTreeSet::new();
    let mut stores = BTreeSet::new();
    while let Some(resource) = pending.pop() {
        if !seen.insert(resource) {
            continue;
        }
        if let Some(ResourceOrigin::Provider {
            role: ResourceRole::StateStore,
            name,
        }) = desired.configuration.resource_origins.get(resource)
        {
            let kind = desired
                .providers
                .iter()
                .find(|provider| {
                    provider.role == ResourceRole::StateStore && &provider.name == name
                })
                .map(|provider| provider.kind.clone())
                .unwrap_or_default();
            stores.insert((name.clone(), kind));
        }
        if let Some(dependencies) = desired.topology.resource_dependencies.get(resource) {
            pending.extend(dependencies.keys());
        }
    }
    stores
}

fn location(definition: &GraphDefinition, name: &str) -> Location {
    let section = RoleSection::ALL
        .iter()
        .find(|section| definition.section(**section).contains_key(name))
        .copied()
        .unwrap_or(RoleSection::Sources);
    Location::root().key(section.key()).key(name)
}

/// The strongly connected component of each node (Tarjan), numbered in the
/// order they complete.
fn strongly_connected(
    nodes: Vec<g::ComponentId>,
    edges: &BTreeSet<(g::ComponentId, g::ComponentId)>,
) -> BTreeMap<g::ComponentId, usize> {
    struct State<'a> {
        edges: &'a BTreeSet<(g::ComponentId, g::ComponentId)>,
        index: BTreeMap<g::ComponentId, usize>,
        low: BTreeMap<g::ComponentId, usize>,
        stack: Vec<g::ComponentId>,
        on_stack: BTreeSet<g::ComponentId>,
        next: usize,
        components: BTreeMap<g::ComponentId, usize>,
        count: usize,
    }
    fn visit(node: &g::ComponentId, state: &mut State<'_>) {
        state.index.insert(node.clone(), state.next);
        state.low.insert(node.clone(), state.next);
        state.next += 1;
        state.stack.push(node.clone());
        state.on_stack.insert(node.clone());
        let successors: Vec<g::ComponentId> = state
            .edges
            .iter()
            .filter(|(from, _)| from == node)
            .map(|(_, to)| to.clone())
            .collect();
        for successor in successors {
            if !state.index.contains_key(&successor) {
                visit(&successor, state);
                let low = state.low[&successor].min(state.low[node]);
                state.low.insert(node.clone(), low);
            } else if state.on_stack.contains(&successor) {
                let low = state.index[&successor].min(state.low[node]);
                state.low.insert(node.clone(), low);
            }
        }
        if state.low[node] == state.index[node] {
            while let Some(member) = state.stack.pop() {
                state.on_stack.remove(&member);
                state.components.insert(member.clone(), state.count);
                if &member == node {
                    break;
                }
            }
            state.count += 1;
        }
    }
    let mut state = State {
        edges,
        index: BTreeMap::new(),
        low: BTreeMap::new(),
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        next: 0,
        components: BTreeMap::new(),
        count: 0,
    };
    for node in nodes {
        if !state.index.contains_key(&node) {
            visit(&node, &mut state);
        }
    }
    state.components
}

#[cfg(test)]
mod tests;
