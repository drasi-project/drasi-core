// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Predictable component IDs (7.2; decided 10 December 2026).
//!
//! With [`super::super::HostFacts::predictable_component_ids`], a new
//! component without an `id` gets an ID derived from what makes it the same
//! component: the instance ID, its name, its kind, its state fingerprint
//! with its version (7.3), the IDs of its producers and the name and kind of
//! each store it is bound to. Feedback and control connections are left
//! out, so the derivation is not recursive.
//!
//! The compile runs twice. The first pass gives each new component a
//! placeholder named after it, which every run gives alike, and learns its
//! fingerprints and graph facts; the IDs are derived from those in
//! dependency order, so a producer's new ID gives its subscribers new IDs; the
//! second pass compiles with them.

use std::collections::{BTreeMap, BTreeSet};

use super::super::error::Location;
use super::super::{DefinitionIssue, GraphDefinition, ProviderSection, RoleSection};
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
    pub(crate) fingerprints: &'a drasi_contracts::Fingerprints,
    /// The name and kind of each store the component is bound to.
    pub(crate) stores: &'a BTreeSet<(String, String)>,
}

/// The predictable ID of a component with `facts`, whose producers (feedback
/// and control connections left out) have the IDs `producers`.
pub(crate) fn predictable_id(facts: &IdFacts<'_>, producers: &BTreeSet<String>) -> g::ComponentId {
    let version = facts.fingerprints.version.to_string();
    let stores: Vec<String> = facts
        .stores
        .iter()
        .map(|(name, kind)| format!("{name}\u{0}{kind}"))
        .collect();
    let mut fields = vec![
        ("instance", facts.instance_id),
        ("name", facts.name),
        ("kind", facts.kind),
        ("fingerprintVersion", version.as_str()),
        ("stateFingerprint", facts.fingerprints.state.as_str()),
    ];
    fields.extend(producers.iter().map(|id| ("producer", id.as_str())));
    fields.extend(stores.iter().map(|store| ("store", store.as_str())));
    g::ComponentId::predictable(fields)
}

/// Derives the predictable ID of each component of `allocated` from the
/// first pass `first` of `definition` (settings resolved). Refuses an ID
/// that another component has or that an entry writes as its `id`.
pub(super) fn derive(
    first: &DesiredInstance,
    definition: &GraphDefinition,
    allocated: &BTreeSet<String>,
    context: &CompileContext<'_>,
) -> Result<BTreeMap<String, g::ComponentId>, Vec<DefinitionIssue>> {
    let topology = &first.topology;
    let by_name: BTreeMap<&str, &g::DesiredComponent> = topology
        .components
        .iter()
        .map(|component| (component.name.as_str(), component))
        .collect();
    // A generated component stands for the component it was generated for.
    let owner = |id: &g::ComponentId| -> g::ComponentId {
        let mut id = id.clone();
        while let Some(origin) = first.configuration.origin(&id) {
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
    let mut derived: BTreeMap<g::ComponentId, g::ComponentId> = BTreeMap::new();
    let placeholders: BTreeMap<g::ComponentId, &str> = allocated
        .iter()
        .filter_map(|name| {
            by_name
                .get(name.as_str())
                .map(|component| (component.descriptor.id().clone(), name.as_str()))
        })
        .collect();
    for placeholder in placeholders.keys() {
        derive_one(
            placeholder,
            &mut derived,
            &mut Vec::new(),
            &Derivation {
                first,
                definition,
                context,
                placeholders: &placeholders,
                edges: &edges,
                components: &components,
            },
        );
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

struct Derivation<'a> {
    first: &'a DesiredInstance,
    definition: &'a GraphDefinition,
    context: &'a CompileContext<'a>,
    placeholders: &'a BTreeMap<g::ComponentId, &'a str>,
    edges: &'a BTreeSet<(g::ComponentId, g::ComponentId)>,
    /// The strongly connected component of each component: a connection
    /// inside one is a feedback connection.
    components: &'a BTreeMap<g::ComponentId, usize>,
}

fn derive_one(
    placeholder: &g::ComponentId,
    derived: &mut BTreeMap<g::ComponentId, g::ComponentId>,
    visiting: &mut Vec<g::ComponentId>,
    with: &Derivation<'_>,
) -> Option<g::ComponentId> {
    if let Some(id) = derived.get(placeholder) {
        return Some(id.clone());
    }
    let name = *with.placeholders.get(placeholder)?;
    if visiting.contains(placeholder) {
        return None;
    }
    visiting.push(placeholder.clone());
    let scc = with.components.get(placeholder);
    let mut producers = BTreeSet::new();
    for (from, _) in with
        .edges
        .iter()
        .filter(|(from, to)| to == placeholder && with.components.get(from) != scc)
    {
        let id = if with.placeholders.contains_key(from) {
            derive_one(from, derived, visiting, with)
        } else {
            Some(from.clone())
        };
        if let Some(id) = id {
            producers.insert(id.to_string());
        }
    }
    visiting.pop();
    let component = with
        .first
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == placeholder)?;
    let entry = RoleSection::ALL
        .iter()
        .find_map(|section| with.definition.section(*section).get(name))?;
    // The fingerprints over the values of this run: the plugin's, else the
    // fallback over the entry with its settings resolved.
    let check = super::super::CheckContext::new(
        with.context.factories,
        with.context.providers,
        with.context.host,
    );
    let fingerprints =
        super::super::compatibility::stored_declaration(with.first, &check, placeholder)
            .and_then(|declaration| declaration.fingerprints)
            .unwrap_or_else(|| super::super::fallback_fingerprints(entry));
    let stores = bound_stores(with.first, component);
    let id = predictable_id(
        &IdFacts {
            instance_id: with.context.instance_id,
            name,
            kind: &entry.kind,
            fingerprints: &fingerprints,
            stores: &stores,
        },
        &producers,
    );
    derived.insert(placeholder.clone(), id.clone());
    Some(id)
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
            section: ProviderSection::Storage,
            name,
        }) = desired.configuration.resource_origins.get(resource)
        {
            let kind = desired
                .providers
                .iter()
                .find(|provider| {
                    provider.section == ProviderSection::Storage && &provider.name == name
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
