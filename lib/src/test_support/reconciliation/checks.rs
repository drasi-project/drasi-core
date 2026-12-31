// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Checkers over a recorded transition: the mutations the controller
//! executed against those the configuration change asked for
//! ([`correspondence`]), and the order of the executed steps
//! ([`ordering`]).
//!
//! The executed mutations are the controller's committed plans
//! ([`Step::Committed`]), as [`MutationIntent`]s, and each must leave its
//! effect among the recorded steps. Beyond the change's own mutations
//! ([`crate::management::intents::expected_mutations`]) the controller
//! performs these, each with its reason ([`Internal`]):
//!
//! - it binds again an unchanged connection whose producer or subscriber it
//!   builds again, updates or restarts, whose pipe uses a rebuilt resource,
//!   or that was not bound before (`preview.rs`, the rebind rules);
//! - it restarts an endpoint of a connection it binds again or unbinds when
//!   the connection's policy cannot replace it in place, and a running
//!   subscriber that receives its first state input;
//! - it builds again the users of a resource it builds again, a component
//!   whose earlier creation failed (a retry), and a never-built subscriber
//!   that binds its own inputs when they change;
//! - it builds again a resource that depends on one it builds again, or one
//!   that was not created before;
//! - it declares and retires the observation resources components report.
//!
//! A directive that has nothing to do is not executed (7.5): a `restart` of
//! a component that is not running and a `replace` of one never built. A
//! component built again takes its new name and metadata with it, so its
//! `RenameComponent` is part of its replacement. A replaced subscriber keeps
//! its bound inputs: the commit hands them to the new object, and the
//! controller plans no rebind for them.
//!
//! A mutation must leave its effect only where it can: a component waiting
//! for a dependency is not created, and a connection one of whose endpoints
//! is not built is not bound.

use super::{CommittedPlan, ComponentOperation, Step};
use crate::graph::{
    ActivationCoupling, BindingState, ComponentId, DesiredRelationship, DesiredTopology,
    DisposeReason, EdgeDefinition, ObservedGraph, RealizationState, ResourceId, ResourceOwnership,
    ResourceRealization, StateIntent,
};
use crate::management::intents::{commit_mutations, directive_mutations, MutationIntent};
use crate::management::DesiredInstance;
use drasi_contracts::configuration_change::ConfigurationChange;
use std::collections::{BTreeMap, BTreeSet};

/// One apply as recorded: the committed states before and after it, its
/// change (none for a request that changed nothing), the observed graph
/// before it, and the steps the controller executed until it converged.
pub struct Transition<'a> {
    /// The committed desired state before the apply.
    pub before: &'a DesiredInstance,
    /// The committed desired state after it.
    pub after: &'a DesiredInstance,
    /// The change the apply produced.
    pub change: Option<&'a ConfigurationChange>,
    /// The observed graph before the apply.
    pub observed: &'a ObservedGraph,
    /// The observed graph once the apply settled.
    pub settled: &'a ObservedGraph,
    /// The recorded steps.
    pub steps: &'a [Step],
}

/// Why the controller executed a mutation the change did not ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Internal {
    /// An unchanged connection bound again with an endpoint or a pipe
    /// resource that is rebuilt or restarted, or that was not bound.
    DependentRebind,
    /// An endpoint of a rebound or unbound connection, or a running
    /// subscriber's first state input, restarted.
    DependentRestart,
    /// A user of a rebuilt resource, a retried failed component or a
    /// never-built subscriber whose inputs change, built again.
    DependentReplace,
    /// A resource depending on a rebuilt one, or one not created before,
    /// built again.
    DependentResource,
    /// An observation resource a component reports.
    Observation,
    /// A component or resource of a recovery domain a verified drain
    /// retired, built again over the changed domain.
    Retirement,
}

/// What [`correspondence`] found.
#[derive(Debug, Default)]
pub struct Correspondence {
    /// The mutations executed.
    pub executed: BTreeSet<MutationIntent>,
    /// The executed mutations the change did not ask for, with the reason.
    pub internal: BTreeMap<MutationIntent, Internal>,
    /// The directive mutations that had nothing to do.
    pub idle_directives: BTreeSet<MutationIntent>,
}

/// The mutations of `plan`, relative to the state before the transition.
pub fn plan_intents(plan: &CommittedPlan, before: &DesiredTopology) -> BTreeSet<MutationIntent> {
    let declared: BTreeSet<&ResourceId> = before.resources.iter().map(|spec| &spec.id).collect();
    let mut intents = BTreeSet::new();
    intents.extend(
        plan.create
            .iter()
            .cloned()
            .map(MutationIntent::PutComponent),
    );
    intents.extend(
        plan.replace
            .iter()
            .cloned()
            .map(MutationIntent::ReplaceComponent),
    );
    intents.extend(
        plan.update
            .iter()
            .cloned()
            .map(MutationIntent::UpdateComponent),
    );
    intents.extend(
        plan.remove
            .iter()
            .map(|component| MutationIntent::RemoveComponents {
                component: component.clone(),
                erase: plan.erase.contains(component),
            }),
    );
    intents.extend(plan.restart.iter().cloned().map(MutationIntent::Restart));
    intents.extend(
        plan.renamed
            .iter()
            .chain(&plan.metadata)
            .cloned()
            .map(MutationIntent::RenameComponent),
    );
    intents.extend(
        plan.rebind
            .iter()
            .chain(&plan.relink)
            .cloned()
            .map(MutationIntent::Bind),
    );
    intents.extend(plan.unbind.iter().cloned().map(MutationIntent::Unbind));
    intents.extend(plan.resources.iter().map(|id| {
        if declared.contains(id) {
            MutationIntent::RebindResource(id.clone())
        } else {
            MutationIntent::PutResource(id.clone())
        }
    }));
    intents.extend(
        plan.remove_resources
            .iter()
            .cloned()
            .map(MutationIntent::RemoveResource),
    );
    intents
}

/// The committed plans among `steps`, with their positions.
pub fn committed(steps: &[Step]) -> Vec<(usize, &CommittedPlan)> {
    steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| match step {
            Step::Committed(plan) => Some((index, plan.as_ref())),
            _ => None,
        })
        .collect()
}

fn built(observed: &ObservedGraph, id: &ComponentId) -> bool {
    observed
        .components
        .get(id)
        .is_some_and(|node| node.realization == RealizationState::Created)
}

fn running(observed: &ObservedGraph, id: &ComponentId) -> bool {
    observed.components.get(id).is_some_and(|node| {
        node.realization == RealizationState::Created
            && node.lifecycle == crate::graph::ComponentLifecycle::Running
    })
}

fn relationship<'t>(
    topology: &'t DesiredTopology,
    edge: &EdgeDefinition,
) -> Option<&'t DesiredRelationship> {
    topology
        .relationships
        .iter()
        .find(|relationship| &relationship.definition == edge)
}

/// The resources `component` uses in `topology`, with what they depend on.
fn needs(topology: &DesiredTopology, component: &ComponentId) -> BTreeSet<ResourceId> {
    topology
        .resources
        .iter()
        .filter(|spec| {
            topology
                .component_resource_users(&spec.id)
                .contains(component)
        })
        .map(|spec| spec.id.clone())
        .collect()
}

/// Checks that the mutations the controller executed are those the change
/// asked for, apart from the documented internal ones, and that each left
/// its effect among the recorded steps.
pub fn correspondence(transition: &Transition<'_>) -> Result<Correspondence, Vec<String>> {
    let before = &transition.before.topology;
    let after = &transition.after.topology;
    let observed = transition.observed;
    let mut problems = Vec::new();
    let mut found = Correspondence::default();
    let mut retired = BTreeSet::new();
    let mut retired_resources = BTreeSet::new();
    for (_, plan) in committed(transition.steps) {
        found.executed.extend(plan_intents(plan, before));
        retired.extend(plan.retired.iter().cloned());
        retired_resources.extend(plan.retired_resources.iter().cloned());
    }
    let (commit, directives) = transition
        .change
        .map(|change| (commit_mutations(change), directive_mutations(change)))
        .unwrap_or_default();
    let mut expected: BTreeSet<MutationIntent> = commit.into_iter().collect();
    for intent in directives {
        let idle = match &intent {
            MutationIntent::Restart(id) => !running(observed, id),
            MutationIntent::ReplaceComponent(id) => !built(observed, id),
            _ => false,
        };
        if idle && !found.executed.contains(&intent) {
            found.idle_directives.insert(intent);
        } else {
            expected.insert(intent);
        }
    }
    for intent in &expected {
        // A component built again takes its new metadata with it.
        let rebuilt = match intent {
            MutationIntent::RenameComponent(id) => {
                found
                    .executed
                    .contains(&MutationIntent::ReplaceComponent(id.clone()))
                    || found
                        .executed
                        .contains(&MutationIntent::PutComponent(id.clone()))
            }
            _ => false,
        };
        if !found.executed.contains(intent) && !rebuilt {
            problems.push(format!("missing {intent:?}"));
        }
    }
    let rebuilt_components: BTreeSet<ComponentId> = found
        .executed
        .iter()
        .filter_map(|intent| match intent {
            MutationIntent::PutComponent(id)
            | MutationIntent::ReplaceComponent(id)
            | MutationIntent::UpdateComponent(id)
            | MutationIntent::Restart(id) => Some(id.clone()),
            _ => None,
        })
        .collect();
    let changed_resources: BTreeSet<ResourceId> = found
        .executed
        .iter()
        .filter_map(|intent| match intent {
            MutationIntent::PutResource(id)
            | MutationIntent::RebindResource(id)
            | MutationIntent::RemoveResource(id) => Some(id.clone()),
            _ => None,
        })
        .collect();
    let touched_edges: Vec<&EdgeDefinition> = found
        .executed
        .iter()
        .filter_map(|intent| match intent {
            MutationIntent::Bind(edge) | MutationIntent::Unbind(edge) => Some(edge),
            _ => None,
        })
        .collect();
    for intent in &found.executed {
        if expected.contains(intent) {
            continue;
        }
        let reason = match intent {
            MutationIntent::Bind(edge) => {
                let unchanged = relationship(before, edge).is_some()
                    && relationship(before, edge) == relationship(after, edge);
                let endpoint = [&edge.from.component, &edge.to.component]
                    .into_iter()
                    .any(|id| rebuilt_components.contains(id));
                let pipe = relationship(after, edge).is_some_and(|relationship| {
                    relationship
                        .pipe
                        .resource_dependencies()
                        .keys()
                        .any(|id| changed_resources.contains(id))
                });
                let unbound = observed
                    .relationships
                    .get(edge)
                    .is_none_or(|state| state.binding != BindingState::Bound);
                (unchanged && (endpoint || pipe || unbound)).then_some(Internal::DependentRebind)
            }
            MutationIntent::Restart(id) => touched_edges
                .iter()
                .any(|edge| &edge.from.component == id || &edge.to.component == id)
                .then_some(Internal::DependentRestart),
            MutationIntent::ReplaceComponent(id) if retired.contains(id) => {
                Some(Internal::Retirement)
            }
            MutationIntent::RebindResource(id) if retired_resources.contains(id) => {
                Some(Internal::Retirement)
            }
            MutationIntent::ReplaceComponent(id) => {
                let uses = needs(before, id)
                    .union(&needs(after, id))
                    .any(|resource| changed_resources.contains(resource));
                let retried = observed.components.get(id).is_some_and(|node| {
                    node.failure.is_some() || node.realization == RealizationState::CreationFailed
                });
                let inputs = !built(observed, id)
                    && touched_edges.iter().any(|edge| &edge.to.component == id);
                (uses || retried || inputs).then_some(Internal::DependentReplace)
            }
            MutationIntent::RebindResource(id) => {
                let mut dependencies = BTreeSet::from([id.clone()]);
                after.include_resource_dependencies(&mut dependencies);
                before.include_resource_dependencies(&mut dependencies);
                dependencies.remove(id);
                let dependent = !dependencies.is_disjoint(&changed_resources);
                let unrealized = observed.resources.get(id).is_none_or(|state| {
                    state.realization != ResourceRealization::Created || state.failure.is_some()
                });
                (dependent || unrealized).then_some(Internal::DependentResource)
            }
            MutationIntent::PutResource(id) | MutationIntent::RemoveResource(id) => {
                let declared = |topology: &DesiredTopology| {
                    topology.resource_configurations.contains_key(id)
                        || topology.resources.iter().any(|spec| &spec.id == id)
                };
                (!declared(after) || !declared(before)).then_some(Internal::Observation)
            }
            _ => None,
        };
        match reason {
            Some(reason) => {
                found.internal.insert(intent.clone(), reason);
            }
            None => problems.push(format!("unexpected {intent:?}")),
        }
    }
    effects(transition, &found, &mut problems);
    if problems.is_empty() {
        Ok(found)
    } else {
        Err(problems)
    }
}

/// Requires each executed mutation to have left its effect.
fn effects(transition: &Transition<'_>, found: &Correspondence, problems: &mut Vec<String>) {
    let steps = transition.steps;
    let observed = transition.observed;
    let settled = transition.settled;
    // A component that is never attempted (waiting for a dependency or a
    // factory) is not created, and a connection one of whose endpoints is
    // not built is not bound; an effect is only required of what can have it.
    let waiting = |id: &ComponentId| {
        settled.components.get(id).is_none_or(|node| {
            matches!(
                node.realization,
                RealizationState::Pending | RealizationState::Blocked
            )
        })
    };
    let launched = |id: &ComponentId, wanted: &dyn Fn(ComponentOperation) -> bool| {
        steps.iter().any(|step| {
            matches!(step, Step::Launched { component, operation } if component == id && wanted(*operation))
        })
    };
    for intent in &found.executed {
        let effect =
            match intent {
                MutationIntent::PutComponent(id) | MutationIntent::ReplaceComponent(id) => {
                    launched(id, &|operation| operation == ComponentOperation::Create)
                        || waiting(id)
                }
                MutationIntent::UpdateComponent(id) => {
                    launched(id, &|operation| {
                        operation == ComponentOperation::Reconfigure
                    }) || !built(observed, id)
                        || !built(settled, id)
                }
                MutationIntent::RemoveComponents { component, erase } => {
                    let intent = if *erase {
                        StateIntent::Erase
                    } else {
                        StateIntent::Preserve
                    };
                    launched(component, &|operation| {
                        matches!(
                            operation,
                            ComponentOperation::Dispose(Some((DisposeReason::Removal, wanted)))
                                | ComponentOperation::Stop(Some((DisposeReason::Removal, wanted)))
                                if wanted == intent
                        )
                    }) || !built(observed, component) && !erase
                }
                MutationIntent::Restart(id) => {
                    !running(observed, id)
                        || launched(id, &|operation| operation == ComponentOperation::Start)
                }
                MutationIntent::Bind(edge) => {
                    steps.contains(&Step::Bound(edge.clone()))
                        || committed(steps)
                            .iter()
                            .any(|(_, plan)| plan.relink.contains(edge))
                        || !built(settled, &edge.from.component)
                        || !built(settled, &edge.to.component)
                }
                MutationIntent::Unbind(edge) => {
                    steps.contains(&Step::Unbound(edge.clone()))
                        || observed
                            .relationships
                            .get(edge)
                            .is_none_or(|state| state.binding != BindingState::Bound)
                }
                MutationIntent::PutResource(id) | MutationIntent::RebindResource(id) => {
                    steps.contains(&Step::Constructed(id.clone()))
                        || settled
                            .resources
                            .get(id)
                            .is_none_or(|state| state.realization == ResourceRealization::Pending)
                        || !transition
                            .after
                            .topology
                            .resource_configurations
                            .contains_key(id)
                }
                MutationIntent::RemoveResource(id) => {
                    steps.contains(&Step::Released(id.clone()))
                        || observed
                            .resources
                            .get(id)
                            .is_none_or(|state| state.realization != ResourceRealization::Created)
                        || transition.before.topology.resources.iter().any(|spec| {
                            &spec.id == id && spec.ownership != ResourceOwnership::Graph
                        })
                }
                MutationIntent::RenameComponent(_) => true,
            };
        if !effect {
            problems.push(format!("{intent:?} left no effect"));
        }
    }
}

/// One ordering rule the steps break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The rule.
    pub rule: Rule,
    /// What breaks it, with the steps' positions.
    pub detail: String,
}

/// The ordering rules of 7.7. The controller keeps every one: a test fails
/// on any violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// A component is created, updated or started only once every
    /// resource it uses that the transition constructs is constructed.
    ResourcesBeforeUsers,
    /// A resource is released only after every user the transition retires
    /// is retired.
    UsersBeforeRelease,
    /// A resource is constructed after the resources it depends on and
    /// released before them.
    ResourceDependencies,
    /// Of a producer and its subscriber that one commit creates (new or
    /// replaced), the producer is created first.
    ProducersBeforeSubscribers,
    /// A connection a commit plans to bind is bound after each of its
    /// endpoints that is then created.
    BindAfterEndpoints,
    /// Of two connections in a chain that the transition binds, the
    /// upstream one is bound first.
    UpstreamBindsFirst,
    /// Of a subscriber and its producer that one commit removes or replaces,
    /// the subscriber is stopped and disposed first.
    SubscribersRemovedFirst,
    /// A connection of a component that a commit removes or replaces, and
    /// that the commit unbinds or binds again, is unbound before that
    /// component is stopped and disposed.
    UnbindBeforeRemoval,
    /// A replaced component is retired before its commit, and created again
    /// after it.
    ReplaceRetiresFirst,
    /// A restarted component is stopped before it starts again, and an
    /// update is applied after its commit.
    RestartAndUpdateOrder,
    /// The directives run after the commit, in their accepted order.
    DirectivesAfterCommit,
    /// Nothing starts while a connection in its part of the graph (the
    /// components connected to it), whose endpoints are built, is still to
    /// be bound.
    StartAfterBinds,
    /// A subscriber starts before its producer, unless its connection requires
    /// the producer to be running first (`requiresRunning`), or it waits for
    /// another producer it requires running.
    ReadersStartFirst,
}

fn position(steps: &[Step], from: usize, wanted: impl Fn(&Step) -> bool) -> Option<usize> {
    steps
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, step)| wanted(step))
        .map(|(index, _)| index)
}

fn positions(steps: &[Step], wanted: impl Fn(&Step) -> bool) -> Vec<usize> {
    steps
        .iter()
        .enumerate()
        .filter(|(_, step)| wanted(step))
        .map(|(index, _)| index)
        .collect()
}

fn creates(steps: &[Step], id: &ComponentId) -> Vec<usize> {
    positions(
        steps,
        |step| matches!(step, Step::Launched { component, operation: ComponentOperation::Create } if component == id),
    )
}

fn retirements(steps: &[Step], id: &ComponentId, reason: DisposeReason) -> Vec<usize> {
    positions(steps, |step| {
        matches!(step, Step::Launched { component, operation:
            ComponentOperation::Dispose(Some((retired, _))) | ComponentOperation::Stop(Some((retired, _))) }
            if component == id && *retired == reason)
    })
}

/// Whether `resource` was constructed when step `index` ran. The recording
/// starts at the apply, so a resource it first shows released was constructed
/// before: the graph's own retry of a failed component can use it before the
/// change commits. A resource it never shows did not change.
fn available(steps: &[Step], resource: &ResourceId, index: usize) -> bool {
    let events = positions(
        steps,
        |step| matches!(step, Step::Constructed(r) | Step::Released(r) if r == resource),
    );
    match events.iter().rev().find(|at| **at < index) {
        Some(at) => matches!(steps[*at], Step::Constructed(_)),
        None => !matches!(
            events.first().map(|at| &steps[*at]),
            Some(Step::Constructed(_))
        ),
    }
}

/// Checks the order of the recorded steps against the rules of 7.7.
pub fn ordering(transition: &Transition<'_>) -> Vec<Violation> {
    let steps = transition.steps;
    let before = &transition.before.topology;
    let after = &transition.after.topology;
    let mut violations = Vec::new();
    let mut violate = |rule: Rule, detail: String| violations.push(Violation { rule, detail });
    let commits = committed(steps);

    // Resources before the components that use them.
    for (index, step) in steps.iter().enumerate() {
        let Step::Launched {
            component,
            operation,
        } = step
        else {
            continue;
        };
        if !matches!(
            operation,
            ComponentOperation::Create
                | ComponentOperation::Reconfigure
                | ComponentOperation::Start
        ) {
            continue;
        }
        for resource in needs(after, component) {
            if !available(steps, &resource, index) {
                violate(
                    Rule::ResourcesBeforeUsers,
                    format!(
                        "{operation:?} {component} at {index} while {resource} is not constructed"
                    ),
                );
            }
        }
    }

    // Users retired before a resource is released.
    for (index, step) in steps.iter().enumerate() {
        let Step::Released(resource) = step else {
            continue;
        };
        for component in before.component_resource_users(resource) {
            for reason in [DisposeReason::Removal, DisposeReason::Replacement] {
                let next = commits.iter().map(|(at, _)| *at).find(|at| *at > index);
                if let Some(late) = retirements(steps, &component, reason)
                    .into_iter()
                    .find(|at| *at > index && next.is_none_or(|next| *at < next))
                {
                    violate(
                        Rule::UsersBeforeRelease,
                        format!(
                            "{resource} released at {index} before {component} is retired at {late}"
                        ),
                    );
                }
            }
        }
    }

    // Resource dependencies.
    let constructed = |id: &ResourceId| {
        positions(
            steps,
            |step| matches!(step, Step::Constructed(r) if r == id),
        )
    };
    let released =
        |id: &ResourceId| positions(steps, |step| matches!(step, Step::Released(r) if r == id));
    for (dependent, dependencies) in after
        .resource_dependencies
        .iter()
        .chain(&before.resource_dependencies)
    {
        for dependency in dependencies.keys() {
            if let (Some(user), Some(provider)) = (
                constructed(dependent).first(),
                constructed(dependency).last(),
            ) {
                if user < provider {
                    violate(
                        Rule::ResourceDependencies,
                        format!(
                            "{dependent} constructed at {user} before {dependency} at {provider}"
                        ),
                    );
                }
            }
            if let (Some(user), Some(provider)) =
                (released(dependent).last(), released(dependency).first())
            {
                if user > provider {
                    violate(
                        Rule::ResourceDependencies,
                        format!(
                            "{dependency} released at {provider} before its dependent {dependent} at {user}"
                        ),
                    );
                }
            }
        }
    }

    // Producers before subscribers, and binds after their endpoints.
    let built_by = |id: &ComponentId, plan: &CommittedPlan| {
        plan.create.contains(id) || plan.replace.contains(id)
    };
    for relationship in &after.relationships {
        let edge = &relationship.definition;
        let (producer, subscriber) = (&edge.from.component, &edge.to.component);
        for (at, plan) in &commits {
            if !built_by(producer, plan) || !built_by(subscriber, plan) {
                continue;
            }
            let first = |id: &ComponentId| creates(steps, id).into_iter().find(|c| c > at);
            if let (Some(p), Some(c)) = (first(producer), first(subscriber)) {
                if c < p {
                    violate(
                        Rule::ProducersBeforeSubscribers,
                        format!(
                            "subscriber {subscriber} created at {c} before producer {producer} at {p}"
                        ),
                    );
                }
            }
        }
        let binds = positions(steps, |step| step == &Step::Bound(edge.clone()));
        if binds.is_empty() {
            continue;
        }
        for endpoint in [producer, subscriber] {
            for created in creates(steps, endpoint) {
                // A replaced subscriber keeps its bound inputs: the commit hands
                // them to the new object, and plans no rebind for them.
                let planned = commits
                    .iter()
                    .rev()
                    .find(|(at, _)| *at < created)
                    .is_some_and(|(_, plan)| plan.rebind.contains(edge));
                if planned && !binds.iter().any(|at| *at > created) {
                    violate(
                        Rule::BindAfterEndpoints,
                        format!("{edge:?} is not bound after {endpoint} is created at {created}"),
                    );
                }
            }
        }
    }
    let bound: Vec<(usize, &EdgeDefinition)> = steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| match step {
            Step::Bound(edge) => Some((index, edge)),
            _ => None,
        })
        .collect();
    for (upstream_at, upstream) in &bound {
        for (downstream_at, downstream) in &bound {
            if upstream.to.component == downstream.from.component
                && downstream_at < upstream_at
                && !bound
                    .iter()
                    .any(|(at, edge)| edge == downstream && at > upstream_at)
            {
                violate(
                    Rule::UpstreamBindsFirst,
                    format!(
                        "{downstream:?} bound at {downstream_at} before {upstream:?} at {upstream_at}"
                    ),
                );
            }
        }
    }

    // Remove: in each commit, the connections of the components it removes
    // or replaces are unbound first, then those components are retired
    // subscribers before producers.
    for (position_in, (at, plan)) in commits.iter().enumerate() {
        let previous = position_in
            .checked_sub(1)
            .map_or(0, |previous| commits[previous].0);
        let retired = |id: &ComponentId| {
            positions(steps, |step| {
                matches!(step, Step::Launched { component, operation:
                    ComponentOperation::Dispose(Some((reason, _))) | ComponentOperation::Stop(Some((reason, _))) }
                    if component == id
                        && matches!(reason, DisposeReason::Removal | DisposeReason::Replacement))
            })
            .into_iter()
            .find(|retired| *retired >= previous && retired < at)
        };
        for relationship in &before.relationships {
            let edge = &relationship.definition;
            let (producer, subscriber) = (&edge.from.component, &edge.to.component);
            if let (Some(p), Some(c)) = (retired(producer), retired(subscriber)) {
                if p < c {
                    violate(
                        Rule::SubscribersRemovedFirst,
                        format!(
                            "producer {producer} retired at {p} before subscriber {subscriber} at {c}"
                        ),
                    );
                }
            }
            if !plan.unbind.contains(edge) && !plan.rebind.contains(edge) {
                continue;
            }
            let unbound = position(steps, previous, |step| step == &Step::Unbound(edge.clone()))
                .filter(|unbound| unbound < at);
            let was_bound = position_in == 0
                && transition
                    .observed
                    .relationships
                    .get(edge)
                    .is_some_and(|state| state.binding == BindingState::Bound);
            for endpoint in [producer, subscriber] {
                let Some(retired) = retired(endpoint) else {
                    continue;
                };
                let late = match unbound {
                    Some(unbound) => unbound > retired,
                    None => was_bound,
                };
                if late {
                    violate(
                        Rule::UnbindBeforeRemoval,
                        format!(
                            "{endpoint} retired at {retired} before {edge:?} is unbound at {unbound:?}"
                        ),
                    );
                }
            }
        }
    }

    // Start: nothing starts while one of its connections is still to be
    // bound, and subscribers start before their producers.
    let starts = |id: &ComponentId| {
        positions(
            steps,
            |step| matches!(step, Step::Launched { component, operation: ComponentOperation::Start } if component == id),
        )
    };
    let halts = |id: &ComponentId| {
        positions(steps, |step| {
            matches!(step, Step::Launched { component, operation:
                ComponentOperation::Stop(_) | ComponentOperation::Dispose(_) } if component == id)
        })
    };
    let running_at = |id: &ComponentId, at: usize| {
        let started = starts(id).into_iter().rfind(|start| *start < at);
        let halted = halts(id).into_iter().rfind(|halt| *halt < at);
        match (started, halted) {
            (Some(started), Some(halted)) => started > halted,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => running(transition.observed, id),
        }
    };
    let bound_at = |edge: &EdgeDefinition, at: usize| {
        let last = steps[..at]
            .iter()
            .rev()
            .find(|step| matches!(step, Step::Bound(e) | Step::Unbound(e) if e == edge));
        match last {
            Some(step) => matches!(step, Step::Bound(_)),
            None => transition
                .observed
                .relationships
                .get(edge)
                .is_some_and(|state| state.binding == BindingState::Bound),
        }
    };
    let retired_between = |id: &ComponentId, from: usize, to: usize| {
        [DisposeReason::Removal, DisposeReason::Replacement]
            .into_iter()
            .flat_map(|reason| retirements(steps, id, reason))
            .chain(creates(steps, id))
            .any(|at| at > from && at < to)
    };
    // The components connected to `id`, through connections and
    // subscriptions, in the topology after the transition.
    let part = |id: &ComponentId| {
        let links: Vec<(&ComponentId, &ComponentId)> = after
            .relationships
            .iter()
            .map(|edge| {
                (
                    &edge.definition.from.component,
                    &edge.definition.to.component,
                )
            })
            .chain(after.subscriptions.iter().map(|(from, to)| (from, to)))
            .collect();
        let mut part = BTreeSet::from([id.clone()]);
        loop {
            let size = part.len();
            for (from, to) in &links {
                if part.contains(*from) || part.contains(*to) {
                    part.insert((*from).clone());
                    part.insert((*to).clone());
                }
            }
            if part.len() == size {
                return part;
            }
        }
    };
    for (b, edge) in &bound {
        let built_from = |id: &ComponentId, s: usize| {
            (creates(steps, id).iter().any(|created| *created < s)
                || built(transition.observed, id))
                && !retired_between(id, s, *b)
        };
        for starting in part(&edge.from.component) {
            for s in starts(&starting).into_iter().filter(|s| s < b) {
                if bound_at(edge, s)
                    || halts(&starting).iter().any(|halt| *halt > s && halt < b)
                    || !built_from(&edge.from.component, s)
                    || !built_from(&edge.to.component, s)
                {
                    continue;
                }
                violate(
                    Rule::StartAfterBinds,
                    format!("{starting} started at {s} before {edge:?} is bound at {b}"),
                );
            }
        }
    }
    for relationship in &after.relationships {
        if relationship.policy.activation == ActivationCoupling::RequiresRunning {
            continue;
        }
        let edge = &relationship.definition;
        let (producer, reader) = (&edge.from.component, &edge.to.component);
        for p in starts(producer) {
            if running_at(reader, p) {
                continue;
            }
            let Some(r) = starts(reader).into_iter().find(|r| *r > p) else {
                continue;
            };
            if creates(steps, reader)
                .iter()
                .any(|created| *created > p && *created < r)
            {
                continue;
            }
            // The subscriber waited for another producer it requires running,
            // started while the subscriber was not running.
            let down = halts(reader)
                .into_iter()
                .rfind(|halt| *halt < p)
                .unwrap_or(0);
            let waited = after.relationships.iter().any(|other| {
                other.definition.to.component == *reader
                    && other.policy.activation == ActivationCoupling::RequiresRunning
                    && starts(&other.definition.from.component)
                        .iter()
                        .any(|q| *q >= down && *q < r)
            });
            if !waited {
                violate(
                    Rule::ReadersStartFirst,
                    format!(
                        "producer {producer} started at {p} before its subscriber {reader} at {r}"
                    ),
                );
            }
        }
    }

    // Replace: retire before the commit, create after it; restart: stop,
    // then start; updates after their commit.
    for (position_in, (at, plan)) in commits.iter().enumerate() {
        let previous = position_in
            .checked_sub(1)
            .map_or(0, |previous| commits[previous].0);
        let next = commits
            .get(position_in + 1)
            .map_or(steps.len(), |(next, _)| *next);
        for id in &plan.replace {
            if let Some(late) = retirements(steps, id, DisposeReason::Replacement)
                .into_iter()
                .find(|retired| retired > at && *retired < next)
            {
                violate(
                    Rule::ReplaceRetiresFirst,
                    format!("{id} retired at {late}, after its commit at {at}"),
                );
            }
            let rebuilt_before = position_in.checked_sub(1).is_some_and(|previous| {
                commits[previous].1.replace.contains(id) || commits[previous].1.create.contains(id)
            });
            if let Some(early) = creates(steps, id)
                .into_iter()
                .find(|created| *created > previous && created < at && !rebuilt_before)
            {
                violate(
                    Rule::ReplaceRetiresFirst,
                    format!("{id} created at {early}, before its commit at {at}"),
                );
            }
        }
        for id in &plan.update {
            if let Some(early) = positions(steps, |step| {
                matches!(step, Step::Launched { component, operation: ComponentOperation::Reconfigure } if component == id)
            })
            .into_iter()
            .find(|reconfigured| *reconfigured > previous && reconfigured < at)
            {
                violate(
                    Rule::RestartAndUpdateOrder,
                    format!("{id} reconfigured at {early}, before its commit at {at}"),
                );
            }
        }
        for id in &plan.restart {
            let stop = position(
                steps,
                previous,
                |step| matches!(step, Step::Launched { component, operation: ComponentOperation::Stop(None) } if component == id),
            );
            let start = position(
                steps,
                previous,
                |step| matches!(step, Step::Launched { component, operation: ComponentOperation::Start } if component == id),
            );
            if let (Some(stop), Some(start)) = (stop, start) {
                if start < stop {
                    violate(
                        Rule::RestartAndUpdateOrder,
                        format!("{id} started at {start} before it is stopped at {stop}"),
                    );
                }
            }
        }
    }

    // Directives after the commit, in their accepted order.
    // The change's own commit is the first, unless it asks the graph for
    // nothing; a directive runs in a later one.
    if let Some(change) = transition.change {
        let asked = commit_mutations(change);
        let main = (!asked.is_empty())
            .then(|| commits.first().map(|(at, _)| *at))
            .flatten();
        let mut last = main;
        for intent in directive_mutations(change) {
            if let Some((at, _)) = commits.iter().find(|(at, plan)| {
                last.is_none_or(|last| *at > last) && plan_intents(plan, before).contains(&intent)
            }) {
                last = Some(*at);
            } else if let Some(main) = main.filter(|_| !asked.contains(&intent)) {
                if commits
                    .iter()
                    .any(|(at, plan)| *at <= main && plan_intents(plan, before).contains(&intent))
                {
                    violate(
                        Rule::DirectivesAfterCommit,
                        format!("{intent:?} runs with the commit at {main}, not after it"),
                    );
                }
            }
        }
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_is_available_from_its_construction_until_its_release() {
        let id = ResourceId::try_new("state-store/durable").unwrap();
        let other = Step::Released(ResourceId::try_new("state-store/other").unwrap());
        let replaced = [
            other.clone(),
            Step::Released(id.clone()),
            other.clone(),
            Step::Constructed(id.clone()),
            other.clone(),
        ];
        assert!(available(&replaced, &id, 0), "constructed before the apply");
        assert!(!available(&replaced, &id, 2), "released");
        assert!(available(&replaced, &id, 4), "constructed again");
        let added = [other.clone(), Step::Constructed(id.clone()), other.clone()];
        assert!(!available(&added, &id, 0), "not constructed yet");
        assert!(available(&added, &id, 2));
        assert!(available(&[other], &id, 0), "unchanged");
    }
}
