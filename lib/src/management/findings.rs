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
use crate::graph::{AwaitedPart, ComponentConstruction, ComponentId, ComponentRole, ResourceId};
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
/// [`crate::status::Fix::ProvideResource`], or [`Problem::NeedNotMet`] or
/// [`Problem::DoesNotFit`] there, with [`crate::status::Fix::ChangeDefinition`], or
/// [`Problem::PluginMissing`] there, with [`crate::status::Fix::RegisterPlugin`]. When the
/// component goes on with the object that it has until its new settings get what they need,
/// the entry is [`Problem::UpdateWaits`] with that problem in it, and holds back nothing. A
/// fault is
/// never a finding: a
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
    /// What is allowed and holds nothing back, and is probably not what the author of
    /// the definition wants, in the graph as the request leaves it.
    pub warnings: Vec<super::Warning>,
}

impl Findings {
    /// The findings of a request, from the waits `was` before it and
    /// `will_wait` after it.
    pub(crate) fn from_waits(
        was: Vec<Cause>,
        will_wait: Vec<Cause>,
        warnings: Vec<super::Warning>,
    ) -> Self {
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
            warnings,
        }
    }
}

/// A component of the configuration, or a name a component waits for that
/// no component has.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Component(ComponentId),
    Missing(String),
}

/// The needs of each component that the definition or a resource of it does not meet, as
/// [`Problem::NeedNotMet`], and its plugin when that is not installed.
pub(crate) type UnmetNeeds = BTreeMap<ComponentId, Vec<Problem>>;

/// The waits of `desired`, as the list of what needs fixing gives them
/// (`lib/spec/graph_topology.qnt`, V2; `lib/spec/component_state.qnt`,
/// `needsFixing`).
///
/// A component bound to a resource that has no entry, or that depends on
/// one, or whose scope lacks a secret store or an identity provider its kind
/// requires, cannot be built: it has "resource missing" for each such
/// resource. Nor can one with a need in `unmet`.
/// A component whose entry names an absent producer or bootstrap provider
/// cannot start: the absent component is "not in the graph". Nor can one start
/// that names an OUT port which its producer does not have.
/// A producer that is in the graph blocks nothing (W3), so an entry holds back only the
/// component that waits for the part.
///
/// The components of `go_on` have an object that works until the new one can be built, so
/// what the new one waits for holds nothing back.
pub(crate) fn findings(
    desired: &DesiredInstance,
    unmet: &UnmetNeeds,
    go_on: &BTreeSet<ComponentId>,
) -> Vec<Cause> {
    let topology = &desired.topology;
    let components: BTreeMap<&ComponentId, &crate::graph::DesiredComponent> = topology
        .components
        .iter()
        .map(|component| (component.descriptor.id(), component))
        .collect();
    // The components the list of what needs fixing names: sources,
    // continuous models and reactions.
    let public: BTreeMap<&ComponentId, &str> = topology
        .components
        .iter()
        .filter(|component| {
            matches!(
                component.role,
                ComponentRole::Source | ComponentRole::ContinuousModel | ComponentRole::Reaction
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
    let mut updates_wait = Vec::new();
    for (id, component) in &components {
        let mut own = Vec::new();
        let mut absent = Vec::new();
        for resource in needed_resources(desired, id, component) {
            if is_unready(
                &resource,
                &present,
                &topology.resource_dependencies,
                &mut unready,
                &mut BTreeSet::new(),
            ) {
                absent.push(Problem::ResourceMissing {
                    resource: crate::lib_core::api::state::resource_name(&resource),
                });
            }
        }
        absent.extend(unmet.get(*id).into_iter().flatten().cloned());
        if let Some(name) = public.get(*id).filter(|_| go_on.contains(*id)) {
            updates_wait.extend(absent.into_iter().map(|on| {
                let problem = Problem::UpdateWaits { on: Box::new(on) };
                Cause::new((*name).to_owned(), problem, Vec::new())
            }));
        } else if !absent.is_empty() {
            unbuilt.insert(*id);
            own.extend(absent);
        }
        if let Some(parts) = awaited.get(*id) {
            for part in parts {
                blocked.insert(*id);
                if let AwaitedPart::Port {
                    producer,
                    port,
                    reason,
                } = part
                {
                    let name = components.get(producer).map(|it| it.name.to_string());
                    own.push(Problem::DoesNotFit {
                        producer: name.unwrap_or_else(|| producer.to_string()),
                        port: port.clone(),
                        cause: reason.clone(),
                    });
                }
            }
        }
        if !own.is_empty() {
            problems.insert(*id, own);
        }
    }

    // The components that do not run.
    let held: BTreeSet<&ComponentId> = unbuilt.union(&blocked).copied().collect();

    // `waitsFor`: what each component that does not run waits for.
    let mut waits: BTreeMap<&ComponentId, BTreeSet<Part>> = BTreeMap::new();
    for id in public.keys().filter(|id| held.contains(*id)) {
        let mut parts: BTreeSet<Part> = BTreeSet::new();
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
    let causes = causes
        .into_iter()
        .map(|((root, _), (problem, holds_back))| {
            let component = match root {
                Part::Component(id) => public
                    .get(&id)
                    .map_or_else(|| id.to_string(), |name| (*name).to_owned()),
                Part::Missing(name) => name,
            };
            Cause::new(component, problem, holds_back.into_iter().collect())
        });
    Cause::in_order(causes.chain(updates_wait))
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
/// The resources that each component cannot be built without and that the graph does not
/// have (T2). An object that has one of them is disposed before it is released (P6).
pub(crate) fn unmet_resources(
    desired: &DesiredInstance,
) -> BTreeMap<ComponentId, BTreeSet<ResourceId>> {
    let topology = &desired.topology;
    let resources = topology.resources.iter().map(|resource| &resource.id);
    let present: BTreeSet<&ResourceId> = resources.collect();
    let mut unready = BTreeMap::new();
    let mut unmet = BTreeMap::new();
    for component in &topology.components {
        let id = component.descriptor.id();
        let mut its = needed_resources(desired, id, component);
        its.retain(|resource| {
            let depends = &topology.resource_dependencies;
            let seen = &mut BTreeSet::new();
            is_unready(resource, &present, depends, &mut unready, seen)
        });
        if !its.is_empty() {
            unmet.insert(id.clone(), its);
        }
    }
    unmet
}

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
    // Every component of a logged graph is in the store of the log (M1).
    needed.extend(topology.log.iter().map(|log| log.store.clone()));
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
