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
//! - "to run" (`toRun`) is not published. A component that is `Stopped` or
//!   `Blocked` is not counted as one the graph will start by itself, and its
//!   problem "not to run" is not reported (it is not in `TO_FIX`).
//! - "stalled" is a failure on record of a component in `Stopping` or
//!   `Disposing`: the graph does not call the hook again by itself.
//! - A pending build that waits for a factory has the problem "plugin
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

use crate::graph::{
    BindingState, ComponentId, DependencyWait, EdgeDefinition, Endpoint, FailurePhase,
    GraphSnapshot, LifecycleState, ObservedComponent, ObservedGraph, RealizationState, ResourceId,
    ResourceRealization,
};
use crate::status::{Cause, ChangeStatus, Problem};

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
        .filter(|node| crate::graph::runtime::Runtime::public_role(desired, node).is_some())
        .map(|node| (node.descriptor.id().clone(), node.name.to_string()))
        .collect()
}

/// The change status and what needs fixing, for one publication.
pub(crate) fn graph_state(desired: &GraphSnapshot, observed: &ObservedGraph) -> GraphState {
    let names = public_names(desired);
    let by_name: BTreeMap<&str, &ComponentId> =
        names.iter().map(|(id, name)| (name.as_str(), id)).collect();
    let state_of = |id: &ComponentId| observed.components.get(id).map(ObservedComponent::state);
    let active = |id: &ComponentId| state_of(id).is_some_and(LifecycleState::is_active);

    let changing = names.keys().any(|id| {
        observed.components.get(id).is_some_and(|component| {
            in_progress(component) || graph_will_act(desired, observed, component)
        })
    });

    // `waitsFor`: a component that is not active waits for each producer
    // that is not active, and for each producer name no component has.
    let mut waits: BTreeMap<ComponentId, BTreeSet<Part>> = BTreeMap::new();
    for id in names.keys() {
        if active(id) {
            continue;
        }
        let mut producers: BTreeSet<Part> = desired
            .data_dependencies(id)
            .into_iter()
            .filter(|producer| names.contains_key(producer) && !active(producer))
            .map(Part::Component)
            .collect();
        if let Some(component) = observed.components.get(id) {
            for wait in &component.waiting_for {
                match wait {
                    DependencyWait::ComponentName { name } => match by_name.get(name.as_str()) {
                        Some(producer) if !active(producer) => {
                            producers.insert(Part::Component((*producer).clone()));
                        }
                        Some(_) => {}
                        None => {
                            producers.insert(Part::Missing(name.to_string()));
                        }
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

    // `needsFixing` and `heldBack`.
    let mut causes: BTreeMap<(Part, String), (Problem, BTreeSet<String>)> = BTreeMap::new();
    for (id, name) in &names {
        for root in roots(id) {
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
    let needs_fixing = causes
        .into_iter()
        .map(|((root, _), (problem, holds_back))| Cause {
            component: match root {
                Part::Component(id) => names.get(&id).cloned().unwrap_or_else(|| id.to_string()),
                Part::Missing(name) => name,
            },
            fix: problem.fix(),
            problem,
            holds_back: holds_back.into_iter().collect(),
        })
        .collect();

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
fn stalled(component: &ObservedComponent) -> bool {
    matches!(
        component.state(),
        LifecycleState::Stopping | LifecycleState::Disposing
    ) && component.failure.is_some()
}

/// `inProgress`, and a component that is `Quiesced`.
fn in_progress(component: &ObservedComponent) -> bool {
    match component.state() {
        LifecycleState::Starting | LifecycleState::Quiescing | LifecycleState::Quiesced => true,
        LifecycleState::Creating | LifecycleState::Stopping | LifecycleState::Disposing => {
            !stalled(component)
        }
        _ => false,
    }
}

/// `graphWillAct`: a build the graph carries out by itself, a failure
/// the graph tries again by itself within its retry limit, or a Blocked
/// component that the graph connects and starts by itself.
fn graph_will_act(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    component: &ObservedComponent,
) -> bool {
    match component.state() {
        LifecycleState::Pending => component.build_queued(),
        LifecycleState::Blocked => blocked_will_start(desired, observed, component),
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
/// graph makes by itself (both ends built and without a failure; a pipe
/// whose store is absent is a wait of its own), or is a connection to a
/// subscriber that does not hold the component's start; while a producer
/// it waits for is active; and while a name it waits for is the name of a
/// component of the graph. Any other wait (a part that is absent, a
/// producer that does not run) leaves it at rest: that is a cause in what
/// needs fixing, not work of the graph.
fn blocked_will_start(
    desired: &GraphSnapshot,
    observed: &ObservedGraph,
    component: &ObservedComponent,
) -> bool {
    let built = |id: &ComponentId| {
        observed.components.get(id).is_some_and(|node| {
            matches!(
                node.realization,
                RealizationState::Created | RealizationState::Blocked
            ) && node.failure.is_none()
        })
    };
    let connects = |definition: &EdgeDefinition, endpoint: &Endpoint| {
        if !desired
            .edges
            .iter()
            .any(|edge| &edge.definition == definition)
        {
            // A connection to a part that is not in the graph: only the
            // subscriber waits for it, and it waits for a change.
            return &definition.from == endpoint;
        };
        let Some(relationship) = observed.relationships.get(definition) else {
            return false;
        };
        relationship.binding == BindingState::Bound
            || (&definition.from == endpoint && !observed.subscriber_holds_producer(definition))
            || (matches!(
                relationship.binding,
                BindingState::Declared | BindingState::Binding
            ) && relationship.failure.is_none()
                && built(&definition.from.component)
                && built(&definition.to.component))
    };
    component.failure.is_none()
        && !component.waiting_for.is_empty()
        && component.waiting_for.iter().all(|wait| match wait {
            DependencyWait::Connection { endpoint } => desired
                .edges
                .iter()
                .map(|edge| (&edge.definition, edge.policy.required_for_binding))
                .chain(
                    desired
                        .unbound_relationships
                        .iter()
                        .map(|edge| (&edge.definition, edge.policy.required_for_binding)),
                )
                .filter(|(definition, required)| {
                    *required && (&definition.from == endpoint || &definition.to == endpoint)
                })
                .all(|(definition, _)| connects(definition, endpoint)),
            DependencyWait::Component { id } => observed
                .components
                .get(id)
                .is_some_and(|producer| producer.state().is_active()),
            // A name that a component of the graph now has: the change that
            // added it connects the component to it.
            DependencyWait::ComponentName { name } => {
                desired.nodes.iter().any(|node| &node.name == name)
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
        LifecycleState::Failed => problems.push(Problem::Failed { cause }),
        LifecycleState::Stopping | LifecycleState::Disposing if stalled(component) => {
            problems.push(Problem::CleanUpFailed { cause })
        }
        LifecycleState::Blocked
            if component
                .failure
                .as_ref()
                .is_some_and(|failure| failure.phase == FailurePhase::Binding) =>
        {
            problems.push(Problem::DoesNotFit { cause })
        }
        _ => {}
    }
    if matches!(
        component.state(),
        LifecycleState::Pending | LifecycleState::CreationFailed
    ) && component.build_deferred()
    {
        for wait in &component.waiting_for {
            match wait {
                DependencyWait::Factory { implementation } => {
                    problems.push(Problem::PluginMissing {
                        kind: implementation.name.to_string(),
                    })
                }
                DependencyWait::Resource { id } => problems.push(Problem::ResourceMissing {
                    resource: resource_name(id),
                }),
                _ => {}
            }
        }
    }
    // A built component that cannot start because the store of an input's
    // pipe is absent (`graph_topology.qnt`, T2).
    if component.state() == LifecycleState::Blocked {
        for wait in &component.waiting_for {
            if let DependencyWait::Resource { id } = wait {
                let problem = Problem::ResourceMissing {
                    resource: resource_name(id),
                };
                if !problems.contains(&problem) {
                    problems.push(problem);
                }
            }
        }
    }
    if matches!(
        component.state(),
        LifecycleState::Pending | LifecycleState::CreationFailed
    ) {
        for resource in needed_resources(desired, id) {
            if let Some(problem) = resource_problem(desired, observed, &resource) {
                if !problems.contains(&problem) {
                    problems.push(problem);
                }
            }
        }
    }
    problems
}
