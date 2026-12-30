// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a configuration leaves waiting (`lib/spec/graph_topology.qnt`, D1-D3,
//! V1-V2): the waits of a stored configuration, from its stored facts alone,
//! in the words of the list of what needs fixing ([`crate::status::Cause`]).
//!
//! [`findings`] is a pure function of a [`DesiredInstance`]: the components
//! that wait for a part their entry names and the configuration does not
//! have (`ComponentRecord::awaiting`), the components bound to a resource
//! that has no entry, and the connections and their policies, which say
//! which other components are held back. No engine, no observation, no I/O.
//! For a started instance whose graph has no failure and no stopped
//! component it gives what [`crate::DrasiLib::needs_fixing`] then gives, in
//! the same order.

use std::collections::{BTreeMap, BTreeSet};

use super::DesiredInstance;
use crate::graph::{
    ActivationCoupling, AwaitedPart, ComponentConstruction, ComponentId, ComponentRole, PortKind,
    ResourceId,
};
use crate::status::{Cause, Problem};

/// What waits in the graph as a request leaves it, and what the request
/// changes of it (`lib/spec/graph_topology.qnt`, V1): the answer of
/// [`crate::DrasiLib::apply`] ([`super::ApplyOutcome::findings`]) and of
/// [`crate::DrasiLib::preview`] ([`super::Preview::findings`]).
///
/// Each entry is a [`Cause`] of the kind the list of what needs fixing
/// holds, and only a wait for an absent part: [`Problem::NotInGraph`] at the
/// name the components wait for, with [`crate::status::Fix::AddComponent`],
/// or [`Problem::ResourceMissing`] at the component that waits, with
/// [`crate::status::Fix::ProvideResource`]. A fault is never a finding: a
/// refused request is [`crate::DrasiError::Refused`].
///
/// `will_wait` is the list of what needs fixing that the graph will have
/// once it has carried out the request, as long as nothing fails and no
/// component is stopped. `makes` and `clears` compare whole entries: an
/// entry that holds back other components after the request than before is
/// in both, so that `will_wait` is always the earlier list without `clears`
/// and with `makes`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Findings {
    /// Every wait of the graph as the request leaves it.
    pub will_wait: Vec<Cause>,
    /// The waits among them that the graph did not have before the request.
    pub makes: Vec<Cause>,
    /// The waits the graph had before the request and no longer has.
    pub clears: Vec<Cause>,
}

impl Findings {
    /// The findings of a request that changes `before` into `after`.
    pub(crate) fn between(before: &DesiredInstance, after: &DesiredInstance) -> Self {
        Self::from_waits(findings(before), findings(after))
    }

    /// The findings of a request, from the waits `was` before it and
    /// `will_wait` after it.
    pub(crate) fn from_waits(was: Vec<Cause>, will_wait: Vec<Cause>) -> Self {
        let makes = will_wait
            .iter()
            .filter(|cause| !was.contains(cause))
            .cloned()
            .collect();
        let clears = was
            .iter()
            .filter(|cause| !will_wait.contains(cause))
            .cloned()
            .collect();
        Self {
            will_wait,
            makes,
            clears,
        }
    }
}

/// A component of the configuration, or a name a component waits for that
/// no component has. Ordered as the list of what needs fixing orders them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Component(ComponentId),
    Missing(String),
}

/// The waits of `desired`, as the list of what needs fixing gives them
/// (`lib/spec/graph_topology.qnt`, V2; `lib/spec/component_state.qnt`,
/// `needsFixing`).
///
/// A component bound to a resource that has no entry, or that depends on
/// one, or whose scope lacks a secret store or an identity provider its kind
/// requires, cannot be built: it has "resource missing" for each such
/// resource.
/// A component whose entry names an absent producer, bootstrap provider or
/// pipe store cannot start: the absent producer or provider is "not in the
/// graph", and the absent pipe store "resource missing" at the component.
/// A component that reads one that cannot be built waits too, and so does
/// one that reads, across a connection whose policy is
/// [`ActivationCoupling::RequiresRunning`], one that cannot start (the
/// difference `lib/spec/component_state.qnt` lists). Each entry holds back
/// every component that waits for it, directly or through others.
pub(crate) fn findings(desired: &DesiredInstance) -> Vec<Cause> {
    let topology = &desired.topology;
    let components: BTreeMap<&ComponentId, &crate::graph::DesiredComponent> = topology
        .components
        .iter()
        .map(|component| (component.descriptor.id(), component))
        .collect();
    // The components the list of what needs fixing names: sources,
    // continuous models and reactions, without a query's own scheduled
    // source.
    let public: BTreeMap<&ComponentId, &str> = topology
        .components
        .iter()
        .filter(|component| {
            matches!(
                component.role,
                ComponentRole::Source | ComponentRole::ContinuousModel | ComponentRole::Reaction
            ) && !matches!(
                &component.construction,
                ComponentConstruction::Factory(specification)
                    if specification.implementation.name.as_ref()
                        == crate::graph::QUERY_SCHEDULED_KIND
            )
        })
        .map(|component| (component.descriptor.id(), component.name.as_str()))
        .collect();
    let by_name: BTreeMap<&str, &ComponentId> =
        public.iter().map(|(id, name)| (*name, *id)).collect();

    // A resource that is absent, or that depends on one that is.
    let present: BTreeSet<&ResourceId> = topology
        .resources
        .iter()
        .map(|resource| &resource.id)
        .collect();
    let mut unready: BTreeMap<ResourceId, bool> = BTreeMap::new();
    // What each component waits for of its own.
    let awaited = super::awaited_parts(desired);
    let mut problems: BTreeMap<&ComponentId, Vec<Problem>> = BTreeMap::new();
    let mut unbuilt: BTreeSet<&ComponentId> = BTreeSet::new();
    let mut blocked: BTreeSet<&ComponentId> = BTreeSet::new();
    for (id, component) in &components {
        let mut own = Vec::new();
        for resource in needed_resources(desired, id, component) {
            if is_unready(
                &resource,
                &present,
                &topology.resource_dependencies,
                &mut unready,
                &mut BTreeSet::new(),
            ) {
                unbuilt.insert(*id);
                own.push(Problem::ResourceMissing {
                    resource: crate::lib_core::api::state::resource_name(&resource),
                });
            }
        }
        if let Some(parts) = awaited.get(*id) {
            for part in parts {
                let resource = match part {
                    AwaitedPart::Build(resource) => {
                        unbuilt.insert(*id);
                        resource
                    }
                    AwaitedPart::Resource(resource) => {
                        blocked.insert(*id);
                        resource
                    }
                    AwaitedPart::Component(_) => {
                        blocked.insert(*id);
                        continue;
                    }
                };
                let problem = Problem::ResourceMissing {
                    resource: crate::lib_core::api::state::resource_name(resource),
                };
                if !own.contains(&problem) {
                    own.push(problem);
                }
            }
        }
        if !own.is_empty() {
            problems.insert(*id, own);
        }
    }

    // The data connections, without those from a bootstrap port, and
    // whether each requires its producer to run.
    let connections: Vec<(&ComponentId, &ComponentId, bool)> = topology
        .relationships
        .iter()
        .filter(|relationship| {
            !components
                .get(&relationship.definition.from.component)
                .and_then(|producer| {
                    producer
                        .descriptor
                        .ports()
                        .iter()
                        .find(|port| port.id() == &relationship.definition.from.port)
                })
                .is_some_and(|port| port.kind() == PortKind::Bootstrap)
        })
        .map(|relationship| {
            (
                &relationship.definition.from.component,
                &relationship.definition.to.component,
                relationship.policy.activation == ActivationCoupling::RequiresRunning,
            )
        })
        .chain(
            topology
                .subscriptions
                .iter()
                .map(|(from, to)| (from, to, false)),
        )
        .collect();

    // The components that do not run: those that wait of their own, and
    // each reader of one that cannot be built, or of one that cannot start
    // across a connection that requires it to run.
    let mut held: BTreeSet<&ComponentId> = unbuilt.union(&blocked).copied().collect();
    loop {
        let more: Vec<&ComponentId> = connections
            .iter()
            .filter(|(producer, subscriber, requires)| {
                held.contains(producer)
                    && (unbuilt.contains(producer) || *requires)
                    && !held.contains(subscriber)
            })
            .map(|(_, subscriber, _)| *subscriber)
            .collect();
        if more.is_empty() {
            break;
        }
        held.extend(more);
    }

    // `waitsFor`: what each component that does not run waits for.
    let mut waits: BTreeMap<&ComponentId, BTreeSet<Part>> = BTreeMap::new();
    for id in public.keys().filter(|id| held.contains(*id)) {
        let mut parts: BTreeSet<Part> = connections
            .iter()
            .filter(|(producer, subscriber, _)| {
                subscriber == id && public.contains_key(producer) && held.contains(producer)
            })
            .map(|(producer, _, _)| Part::Component((*producer).clone()))
            .collect();
        for part in awaited.get(*id).into_iter().flatten() {
            if let AwaitedPart::Component(name) = part {
                match by_name.get(name.as_str()) {
                    Some(producer) if held.contains(*producer) => {
                        parts.insert(Part::Component((*producer).clone()));
                    }
                    Some(_) => {}
                    None => {
                        parts.insert(Part::Missing(name.to_string()));
                    }
                }
            }
        }
        waits.insert(*id, parts);
    }

    // `causeRoots`, `needsFixing` and `heldBack`.
    let mut causes: BTreeMap<(Part, String), (Problem, BTreeSet<String>)> = BTreeMap::new();
    for (id, name) in public.iter().filter(|(id, _)| held.contains(*id)) {
        let mut seen = BTreeSet::from([Part::Component((*id).clone())]);
        let mut next = vec![(*id).clone()];
        while let Some(current) = next.pop() {
            for part in waits.get(&current).into_iter().flatten() {
                if seen.insert(part.clone()) {
                    if let Part::Component(producer) = part {
                        next.push(producer.clone());
                    }
                }
            }
        }
        for root in seen {
            let at = match &root {
                Part::Missing(_) => vec![Problem::NotInGraph],
                Part::Component(component) => problems.get(component).cloned().unwrap_or_default(),
            };
            for problem in at {
                causes
                    .entry((root.clone(), problem.to_string()))
                    .or_insert_with(|| (problem, BTreeSet::new()))
                    .1
                    .insert((*name).to_owned());
            }
        }
    }
    causes
        .into_iter()
        .map(|((root, _), (problem, holds_back))| Cause {
            component: match root {
                Part::Component(id) => public
                    .get(&id)
                    .map_or_else(|| id.to_string(), |name| (*name).to_owned()),
                Part::Missing(name) => name,
            },
            fix: problem.fix(),
            problem,
            holds_back: holds_back.into_iter().collect(),
        })
        .collect()
}

/// Whether `resource` has no entry, or depends on one that has none:
/// the components bound to it cannot be built.
fn is_unready(
    resource: &ResourceId,
    present: &BTreeSet<&ResourceId>,
    dependencies: &BTreeMap<ResourceId, BTreeMap<ResourceId, crate::graph::ResourcePurpose>>,
    memo: &mut BTreeMap<ResourceId, bool>,
    visiting: &mut BTreeSet<ResourceId>,
) -> bool {
    if let Some(known) = memo.get(resource) {
        return *known;
    }
    if !present.contains(resource) {
        memo.insert(resource.clone(), true);
        return true;
    }
    if !visiting.insert(resource.clone()) {
        return false;
    }
    let waits = dependencies
        .get(resource)
        .into_iter()
        .flat_map(|each| each.keys())
        .any(|dependency| is_unready(dependency, present, dependencies, memo, visiting));
    visiting.remove(resource);
    memo.insert(resource.clone(), waits);
    waits
}

/// The resources the component `id` is bound to: those its specification
/// names and those generated for it, with every resource they depend on.
fn needed_resources(
    desired: &DesiredInstance,
    id: &ComponentId,
    component: &crate::graph::DesiredComponent,
) -> BTreeSet<ResourceId> {
    let topology = &desired.topology;
    let mut needed: BTreeSet<ResourceId> = topology
        .component_resources
        .get(id)
        .cloned()
        .unwrap_or_default();
    if let ComponentConstruction::Factory(specification) = &component.construction {
        needed.extend(specification.dependencies.values().flatten().cloned());
        needed.extend(
            specification
                .configuration
                .values()
                .flat_map(|value| value.resources())
                .cloned(),
        );
    }
    let mut next: Vec<ResourceId> = needed.iter().cloned().collect();
    while let Some(resource) = next.pop() {
        for dependency in topology
            .resource_dependencies
            .get(&resource)
            .into_iter()
            .flat_map(|dependencies| dependencies.keys())
        {
            if needed.insert(dependency.clone()) {
                next.push(dependency.clone());
            }
        }
    }
    needed
}
