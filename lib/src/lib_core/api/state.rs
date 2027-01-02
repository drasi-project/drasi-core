// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The change status of the graph and the list of what needs fixing, read
//! from one publication of the graph, as `lib/spec/component_state.qnt`
//! defines them (`changing`, `graphStatus`, `problemsAt`, `waitsFor`,
//! `causeRoots`, `needsFixing`, `heldBack`).
//!
//! The graph does not publish everything the model reads. Where it does
//! not, this module reads the nearest published fact:
//!
//! - A component that is `Stopped` and is to run (`ObservedComponent::to_run`) is
//!   one the graph will start by itself when its start is queued
//!   (`GraphRegistrySnapshot::due_starts`): not while the instance does not run.
//!   The problem "not to run" is not reported (it is not in `TO_FIX`).
//! - "stalled" is a failed clean-up hook on record of a component in
//!   `Stopping`, `Disposing` or `Creating` that the graph does not call
//!   again by itself (`ObservedGraph::own_retry_due`).
//! - A pending build that waits for a component type has the problem "plugin
//!   missing", and one that waits for a resource "resource missing" (the
//!   model's `NoResource`).
//! - A resource the graph could not make, or one that waits for an absent
//!   resource it depends on, holds the build of each component that needs
//!   it, directly or through the resources it depends on: a component that
//!   is Pending or CreationFailed has "resource missing" for it, and "clean-up
//!   failed" when the resource's own clean-up failed and it still holds
//!   the part (`lib/spec/dependency_wait.qnt`, W4).
//! - The model's retirement of a component (`canBeginDispose`) and the
//!   release of a resource (`canReleaseResource`) are not published; the
//!   management status, which is reconciling until the graph has applied
//!   an accepted revision, stands for them.

use std::collections::{BTreeMap, BTreeSet};

use drasi_graph_runner::LostInput;

use crate::definition::{error::Location, RoleSection};
use crate::graph::{
    BindingState, ComponentId, DependencyWait, EdgeDefinition, FailurePhase, GraphRegistrySnapshot,
    GraphSnapshot, LifecycleState, ObservedComponent, ObservedGraph, RealizationState, ResourceId,
    ResourceRealization,
};
use crate::status::{Cause, ChangeStatus, Fix, Problem, SlowInput};

/// A component of the graph, or a name another component waits for that
/// no component of the graph has (the model's "not in the graph").
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Component(ComponentId),
    Missing(String),
}

/// What the graph says about its change and its problems.
pub(crate) struct GraphState {
    pub(crate) change: ChangeStatus,
    pub(crate) needs_fixing: Vec<Cause>,
}

/// The public components of `desired`, by ID, with their names.
pub(crate) fn public_names(desired: &GraphSnapshot) -> BTreeMap<ComponentId, String> {
    desired
        .nodes
        .iter()
        .filter(|node| crate::graph::runtime::Runtime::public_role(node).is_some())
        .map(|node| (node.descriptor.id().clone(), node.name.to_string()))
        .collect()
}

/// Whether a step of the component `id` is under way, or the graph takes one by itself.
pub(crate) fn is_changing(publication: &GraphRegistrySnapshot, id: &ComponentId) -> bool {
    let (desired, observed) = (&*publication.desired, &*publication.observed);
    observed.components.get(id).is_some_and(|component| {
        in_progress(desired, observed, component, id)
            || component.state() == LifecycleState::Stopped && publication.due_starts.contains(id)
            || publication
                .new_objects
                .get(id)
                .is_some_and(|object| object.under_way)
            || publication.to_answer.contains_key(id)
            || graph_will_act(publication, component)
    })
}

/// Whether the component waits for the open change that adds it (P11).
fn waits_for_its_change(publication: &GraphRegistrySnapshot, id: &ComponentId) -> bool {
    let open = publication.open_change.as_ref();
    open.is_some_and(|open| open.waits.contains(id))
}

/// The change status and what needs fixing, for one publication.
pub(crate) fn graph_state(publication: &GraphRegistrySnapshot) -> GraphState {
    let (desired, observed) = (&*publication.desired, &*publication.observed);
    let names = public_names(desired);
    // One that waits for its change is not in the graph yet for its readers (P11).
    let by_name: BTreeMap<&str, &ComponentId> = names
        .iter()
        .filter(|(id, _)| !waits_for_its_change(publication, id))
        .map(|(id, name)| (name.as_str(), id))
        .collect();
    let state_of = |id: &ComponentId| observed.components.get(id).map(ObservedComponent::state);
    let active = |id: &ComponentId| state_of(id).is_some_and(LifecycleState::is_active);
    // One that is accepted and not in the graph yet waits for a removal, and so does what reads
    // it (T3, P5). The graph can have it with another name, until that one has left.
    let held_back = &publication.held_back;
    let comes = |id: &ComponentId, name: &String| names.get(id) != Some(name);
    let to_come = held_back.iter().filter(|(id, it)| comes(id, &it.name));
    let to_come: BTreeMap<&str, _> = to_come.map(|(_, it)| (it.name.as_str(), &it.by)).collect();

    // The data flow follows the states in a step of the graph's own (G1).
    let flow_follows = !publication.flow_behind.is_empty();
    // An open change never rests.
    let changing = flow_follows
        || publication.open_change.is_some()
        || names.keys().any(|id| is_changing(publication, id));

    // `waitsFor`: a component that is not active waits for each producer name that no
    // component has. A producer that is in the graph blocks nothing (W3), except on the older
    // data path, where the graph publishes that the component waits for it.
    let mut waits: BTreeMap<ComponentId, BTreeSet<Part>> = BTreeMap::new();
    for id in names.keys() {
        let mut producers: BTreeSet<Part> = BTreeSet::new();
        if let Some(component) = observed.components.get(id).filter(|_| !active(id)) {
            for wait in &component.waiting_for {
                match wait {
                    DependencyWait::ComponentName { name } => match by_name.get(name.as_str()) {
                        Some(producer) if !active(producer) => {
                            producers.insert(Part::Component((*producer).clone()));
                        }
                        Some(_) => {}
                        None => match to_come.get(name.as_str()) {
                            Some(by) => producers.extend(by.iter().cloned().map(Part::Component)),
                            None => {
                                producers.insert(Part::Missing(name.to_string()));
                            }
                        },
                    },
                    DependencyWait::Component { id: producer }
                        if names.contains_key(producer) && !active(producer) =>
                    {
                        producers.insert(Part::Component(producer.clone()));
                    }
                    _ => {}
                }
            }
        }
        let held = held_back.get(id).into_iter().flat_map(|it| &it.by);
        producers.extend(held.cloned().map(Part::Component));
        waits.insert(id.clone(), producers);
    }

    // `causeRoots`: the component, and each part it waits for, directly or
    // through other parts that wait.
    let roots = |id: &ComponentId| -> BTreeSet<Part> {
        let mut seen = BTreeSet::from([Part::Component(id.clone())]);
        let mut next = vec![id.clone()];
        while let Some(current) = next.pop() {
            for part in waits.get(&current).into_iter().flatten() {
                if seen.insert(part.clone()) {
                    if let Part::Component(producer) = part {
                        next.push(producer.clone());
                    }
                }
            }
        }
        seen
    };

    // `needsFixing` and `heldBack`. One that works on waits for nothing.
    let of_the_graph = names.iter().map(|(id, name)| match active(id) {
        true => (BTreeSet::from([Part::Component(id.clone())]), name),
        false => (roots(id), name),
    });
    let others = held_back.iter().filter(|(id, it)| comes(id, &it.name));
    let others = others.map(|(_, it)| (it.by.iter().flat_map(roots).collect(), &it.name));
    let mut causes: BTreeMap<(Part, String), (Problem, BTreeSet<String>)> = BTreeMap::new();
    for (roots, name) in of_the_graph.chain(others) {
        for root in roots {
            for problem in problems_at(&root, desired, observed) {
                let key = (root.clone(), problem.to_string());
                causes
                    .entry(key)
                    .or_insert_with(|| (problem, BTreeSet::new()))
                    .1
                    .insert(name.clone());
            }
        }
    }
    let causes = causes
        .into_iter()
        .map(|((root, _), (problem, holds_back))| {
            // The graph cannot build another object for one that the program supplied.
            let is_final = matches!(&root, Part::Component(id) if desired.has_a_supplied_object(id))
                && matches!(
                    problem,
                    Problem::CreationFailed { .. } | Problem::Damaged { .. }
                );
            let component = match root {
                Part::Component(id) => names.get(&id).cloned().unwrap_or_else(|| id.to_string()),
                Part::Missing(name) => name,
            };
            let mut cause = Cause::new(component, problem, holds_back.into_iter().collect());
            if is_final {
                cause.fix = Fix::AddAgain;
            }
            cause
        });
    // These change no state, so they hold nothing back.
    let of_objects = names.iter().flat_map(|(id, name)| {
        let object = publication.new_objects.get(id);
        let failed = object.into_iter().flat_map(|object| {
            let not_built = object.not_built.as_ref();
            let not_built = not_built.map(|failure| Problem::UpdateNotBuilt {
                failure: failure.cause.to_string(),
            });
            let not_disposed = object.not_disposed.as_ref().filter(|_| !object.under_way);
            let not_disposed = not_disposed.map(|failure| Problem::CleanUpFailed {
                cause: failure.cause.to_string(),
            });
            let waits = match &object.waits_for[..] {
                [] => Vec::new(),
                waits => absent_for_build(desired, observed, id, waits),
            };
            let waits = waits
                .into_iter()
                .map(|on| Problem::UpdateWaits { on: Box::new(on) });
            waits.chain(not_built).chain(not_disposed)
        });
        failed.map(|problem| Cause::new(name.clone(), problem, Vec::new()))
    });
    let needs_fixing = Cause::in_order(causes.chain(of_objects));

    GraphState {
        change: if changing {
            ChangeStatus::Changing
        } else {
            ChangeStatus::Settled
        },
        needs_fixing,
    }
}

/// Whether the component is stalled: its `stop` or `dispose` failed and
/// the graph does not call it again by itself.
pub(crate) fn stalled(observed: &ObservedGraph, component: &ObservedComponent) -> bool {
    component.clean_up_failed() && !observed.own_retry_due(component)
}

/// The resources whose clean-up failed and that hold the component in
/// `Disposing`: it leaves the graph when they are released.
fn held_by_clean_up(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    component: &ObservedComponent,
    id: &ComponentId,
) -> Vec<Problem> {
    if component.state() != LifecycleState::Disposing || component.failure.is_some() {
        return Vec::new();
    }
    needed_resources(desired, id)
        .iter()
        .filter_map(|resource| resource_problem(desired, observed, resource))
        .filter(|problem| matches!(problem, Problem::CleanUpFailed { .. }))
        .collect()
}

/// `inProgress`, and a component that is `Quiesced`.
fn in_progress(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    component: &ObservedComponent,
    id: &ComponentId,
) -> bool {
    match component.state() {
        LifecycleState::Starting | LifecycleState::Quiescing | LifecycleState::Quiesced => true,
        LifecycleState::Creating | LifecycleState::Stopping | LifecycleState::Disposing => {
            !stalled(observed, component)
                && held_by_clean_up(desired, observed, component, id).is_empty()
        }
        _ => false,
    }
}

/// `graphWillAct`: a build the graph carries out by itself, a failure
/// the graph tries again by itself within its retry limit, or a Blocked
/// component that the graph connects and starts by itself.
fn graph_will_act(publication: &GraphRegistrySnapshot, component: &ObservedComponent) -> bool {
    let (desired, observed) = (&*publication.desired, &*publication.observed);
    match component.state() {
        LifecycleState::Pending => component.build_queued(),
        LifecycleState::Blocked => {
            // A port that comes with the new object of a producer is there after its switch.
            let comes = |id: &ComponentId| {
                let object = publication.new_objects.get(id);
                object.is_none_or(|object| object.switches_to.is_none() || object.under_way)
            };
            // One whose clean-up waits for a request can be on its way out of the graph, and one
            // that is disposed for its removal is (P5).
            let is_there = |id: &ComponentId| {
                let node = observed.components.get(id);
                !waits_for_its_change(publication, id)
                    && !node.is_some_and(|node| {
                        stalled(observed, node) || node.state() == LifecycleState::Disposing
                    })
            };
            blocked_will_start(desired, observed, component, comes, is_there)
        }
        LifecycleState::CreationFailed | LifecycleState::Failed => {
            observed.own_retry_due(component)
        }
        _ => false,
    }
}

/// Whether the graph starts the Blocked `component` by itself: it has no
/// failure, and each part it waits for is one the graph provides without a
/// change from outside. The model's `settle` makes a Blocked component
/// Stopped, and `canAutoStart` starts it, as soon as every producer it takes
/// input from has started; the code also connects each input first. So the
/// graph still acts while a connection the component waits for is one the
/// graph makes by itself (both ends built and without a failure); while a producer
/// it waits for is active; and while a name it waits for is the name of a
/// component of the graph. Any other wait (a part that is absent, a
/// producer that does not run) leaves it at rest: that is a cause in what
/// needs fixing, not work of the graph.
fn blocked_will_start(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    component: &ObservedComponent,
    comes: impl Fn(&ComponentId) -> bool,
    is_there: impl Fn(&ComponentId) -> bool,
) -> bool {
    let built = |id: &ComponentId| {
        observed.components.get(id).is_some_and(|node| {
            matches!(
                node.realization,
                RealizationState::Created | RealizationState::Blocked
            ) && node.failure.is_none()
        })
    };
    let connects = |definition: &EdgeDefinition| {
        if !desired
            .edges
            .iter()
            .any(|edge| &edge.definition == definition)
        {
            // A connection to a part that is not in the graph waits for a change.
            return false;
        };
        let Some(relationship) = observed.relationships.get(definition) else {
            return false;
        };
        relationship.binding == BindingState::Bound
            || (matches!(
                relationship.binding,
                BindingState::Declared | BindingState::Binding
            ) && relationship.failure.is_none()
                && built(&definition.from.component)
                && comes(&definition.from.component)
                && built(&definition.to.component))
    };
    component.failure.is_none()
        && !component.waiting_for.is_empty()
        && component.waiting_for.iter().all(|wait| match wait {
            DependencyWait::Connection { endpoint } => desired
                .edges
                .iter()
                .map(|edge| (&edge.definition, !edge.policy.orphan_permitted))
                .chain(
                    desired
                        .unbound_relationships
                        .iter()
                        .map(|edge| (&edge.definition, !edge.policy.orphan_permitted)),
                )
                .filter(|(definition, required)| *required && &definition.to == endpoint)
                .all(|(definition, _)| connects(definition)),
            DependencyWait::Component { id } => observed
                .components
                .get(id)
                .is_some_and(|producer| producer.state().is_active()),
            // A name that a component of the graph now has: the change that
            // added it connects the component to it.
            DependencyWait::ComponentName { name } => {
                let mut nodes = desired.nodes.iter();
                nodes.any(|node| &node.name == name && is_there(node.descriptor.id()))
            }
            _ => false,
        })
}

fn damaged(component: &ObservedComponent) -> bool {
    component
        .failure
        .as_ref()
        .is_some_and(|failure| failure.cause.damages_generation())
}

/// The inputs that the component lost its place at, when that is its failure (S3, G9).
fn slow_inputs(
    desired: &GraphSnapshot,
    component: &ObservedComponent,
    id: &ComponentId,
) -> Option<Vec<SlowInput>> {
    let lost = crate::graph::lost_inputs(&component.failure.as_ref()?.cause)?;
    let of = |input: &LostInput| {
        let mut edges = desired.edges.iter().map(|edge| &edge.definition);
        let edge = edges
            .find(|edge| &edge.to.component == id && edge.to.port.as_str() == input.port.as_str());
        let place = edge.and_then(|edge| {
            let mut nodes = desired.nodes.iter();
            let sender = nodes.find(|node| node.descriptor.id() == &edge.from.component)?;
            let place = Location::root()
                .key(RoleSection::of(sender.role).key())
                .key(sender.name.as_str());
            Some(
                place
                    .key("ports")
                    .key(edge.from.port.as_str())
                    .key("buffer"),
            )
        });
        SlowInput {
            port: input.port.clone(),
            from: input.sender.clone(),
            buffer: place.map(|place| place.to_string()).unwrap_or_default(),
        }
    };
    Some(lost.iter().map(of).collect())
}

fn cause_text(component: &ObservedComponent) -> String {
    component
        .failure
        .as_ref()
        .map(|failure| failure.cause.to_string())
        .unwrap_or_default()
}

/// The resources the component `id` needs: those its specification names
/// and those generated for it, with every resource they depend on.
fn needed_resources(desired: &GraphSnapshot, id: &ComponentId) -> BTreeSet<ResourceId> {
    let mut needed: BTreeSet<ResourceId> = desired
        .component_resources
        .get(id)
        .cloned()
        .unwrap_or_default();
    if let Some(specification) = desired.specifications.get(id) {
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
        for dependency in desired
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

/// What keeps the needed resource `resource` from the components that need
/// it: it failed, its clean-up failed, it waits for a resource it depends
/// on, or it is an absent resource another declared resource depends on.
fn resource_problem(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    resource: &ResourceId,
) -> Option<Problem> {
    let state = observed.resources.get(resource);
    if !desired.resources.contains_key(resource) {
        let prerequisite = desired
            .resource_dependencies
            .values()
            .any(|dependencies| dependencies.contains_key(resource));
        let created = state.is_some_and(|state| {
            state.realization == ResourceRealization::Created && state.failure.is_none()
        });
        return (prerequisite && !created).then(|| Problem::ResourceMissing {
            resource: resource_name(resource),
        });
    }
    if let Some((state, failure)) =
        state.and_then(|state| state.failure.as_ref().map(|failure| (state, failure)))
    {
        return Some(match state.realization {
            ResourceRealization::CleanupRequired => Problem::CleanUpFailed {
                cause: format!("resource {resource}: {}", failure.cause),
            },
            _ => Problem::ResourceMissing {
                resource: resource_name(resource),
            },
        });
    }
    let waits = desired
        .resource_dependencies
        .get(resource)
        .into_iter()
        .flat_map(|dependencies| dependencies.keys())
        .any(|dependency| {
            !observed.resources.get(dependency).is_some_and(|state| {
                state.realization == ResourceRealization::Created && state.failure.is_none()
            })
        });
    waits.then(|| Problem::ResourceMissing {
        resource: resource_name(resource),
    })
}

/// How what needs fixing names a resource: a declared store or provider
/// by its role and name (``store `disk` ``), the secret store or identity
/// provider a component's scope lacks as "a secret store" or "an identity
/// provider", any other by its ID.
pub(crate) fn resource_name(resource: &ResourceId) -> String {
    match crate::management::scope_role(resource) {
        Some(crate::definition::ResourceRole::SecretStore) => return "a secret store".to_owned(),
        Some(crate::definition::ResourceRole::IdentityProvider) => {
            return "an identity provider".to_owned()
        }
        _ => {}
    }
    for (prefix, role) in [
        ("state-store/", "store"),
        ("identity-provider/", "identity provider"),
        ("secret-store/", "secret store"),
    ] {
        if let Some(name) = resource.as_str().strip_prefix(prefix) {
            return format!("{role} `{name}`");
        }
    }
    resource.to_string()
}

fn component_name(desired: &GraphSnapshot, id: &ComponentId) -> String {
    let node = desired.nodes.iter().find(|node| node.descriptor.id() == id);
    node.map_or_else(|| id.to_string(), |node| node.name.to_string())
}

/// The connections into `id` that the graph could not make, each with `cause`.
fn connections_that_failed(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    id: &ComponentId,
    cause: &str,
) -> Vec<Problem> {
    let into = observed.relationships.iter();
    let into = into
        .filter(|(edge, relationship)| &edge.to.component == id && relationship.failure.is_some());
    into.map(|(edge, _)| Problem::DoesNotFit {
        producer: component_name(desired, &edge.from.component),
        port: Some(edge.from.port.to_string()),
        cause: cause.to_owned(),
    })
    .collect()
}

/// `problemsAt`, for the problems that need fixing (`TO_FIX`).
fn problems_at(part: &Part, desired: &GraphSnapshot, observed: &ObservedGraph) -> Vec<Problem> {
    let id = match part {
        Part::Missing(_) => return vec![Problem::NotInGraph],
        Part::Component(id) => id,
    };
    let Some(component) = observed.components.get(id) else {
        return Vec::new();
    };
    let mut problems = Vec::new();
    let cause = cause_text(component);
    match component.state() {
        LifecycleState::CreationFailed => problems.push(Problem::CreationFailed { cause }),
        LifecycleState::Failed if component.update_failed() => {
            problems.push(Problem::UpdateRefused { cause })
        }
        LifecycleState::Failed if damaged(component) => problems.push(Problem::Damaged { cause }),
        LifecycleState::Failed => problems.push(match slow_inputs(desired, component, id) {
            Some(inputs) => Problem::TooSlow { inputs },
            None => Problem::Failed { cause },
        }),
        LifecycleState::Creating | LifecycleState::Stopping | LifecycleState::Disposing
            if stalled(observed, component) =>
        {
            problems.push(Problem::CleanUpFailed { cause })
        }
        LifecycleState::Disposing => {
            problems.extend(held_by_clean_up(desired, observed, component, id))
        }
        LifecycleState::Blocked
            if component
                .failure
                .as_ref()
                .is_some_and(|failure| failure.phase == FailurePhase::Binding) =>
        {
            problems.extend(connections_that_failed(desired, observed, id, &cause))
        }
        _ => {}
    }
    if matches!(
        component.state(),
        LifecycleState::Pending | LifecycleState::CreationFailed
    ) && component.build_deferred()
    {
        problems.extend(component.waiting_for.iter().filter_map(absent_part));
    }
    // A built component that cannot start because a resource that it uses is
    // absent (`graph_topology.qnt`, T2), or because a producer does not have the port that an
    // input names (P7).
    if component.state() == LifecycleState::Blocked {
        for wait in &component.waiting_for {
            let problem = match wait {
                DependencyWait::Resource { id } => Problem::ResourceMissing {
                    resource: resource_name(id),
                },
                DependencyWait::Port {
                    producer,
                    port,
                    reason,
                } => Problem::DoesNotFit {
                    producer: component_name(desired, producer),
                    port: port.clone(),
                    cause: reason.clone(),
                },
                _ => continue,
            };
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
    }
    if matches!(
        component.state(),
        LifecycleState::Pending | LifecycleState::CreationFailed
    ) {
        add_resource_problems(&mut problems, desired, observed, id);
    }
    problems
}

/// What a build waits for, as a problem.
fn absent_part(wait: &DependencyWait) -> Option<Problem> {
    match wait {
        DependencyWait::ComponentType { implementation } => Some(Problem::PluginMissing {
            kind: implementation.name.to_string(),
        }),
        DependencyWait::Resource { id } => Some(Problem::ResourceMissing {
            resource: resource_name(id),
        }),
        wait => Problem::of_need(wait),
    }
}

/// What the build of an object for the component `id` waits for.
fn absent_for_build(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    id: &ComponentId,
    waits: &[DependencyWait],
) -> Vec<Problem> {
    let mut problems = waits.iter().filter_map(absent_part).collect();
    add_resource_problems(&mut problems, desired, observed, id);
    problems
}

fn add_resource_problems(
    problems: &mut Vec<Problem>,
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    id: &ComponentId,
) {
    for resource in needed_resources(desired, id) {
        if let Some(problem) = resource_problem(desired, observed, &resource) {
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
    }
}
