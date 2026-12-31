// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Checkers over a recorded transition: what the controller executed, each
//! mutation with its effect ([`executed`]), and the order of the executed
//! steps ([`ordering`]).
//!
//! The executed mutations are the controller's committed plans
//! ([`Step::Committed`]), as [`MutationIntent`]s, and each must leave its
//! effect among the recorded steps.
//!
//! A mutation must leave its effect only where it can: a component waiting
//! for a dependency is not created, and a connection one of whose endpoints
//! is not built is not bound.

use super::{CommittedPlan, ComponentOperation, Exchange, Step};
use crate::graph::{
    BindingState, ComponentId, DesiredTopology, DisposeReason, EdgeDefinition, ObservedGraph,
    RealizationState, ResourceId, ResourceOwnership, ResourceRealization, StateIntent,
};
use crate::management::journal::accepted_directives;
use crate::management::{DesiredInstance, DirectiveAction};
use drasi_contracts::configuration_change::ConfigurationChange;
use std::collections::BTreeSet;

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

/// A mutation that the controller executed, by the component, connection or
/// resource it changes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MutationIntent {
    /// `PutComponent`: build a new component.
    PutComponent(ComponentId),
    /// `RenameComponent`: change graph-owned metadata only.
    RenameComponent(ComponentId),
    /// `UpdateComponent`: apply an update to the existing object.
    UpdateComponent(ComponentId),
    /// `ReplaceComponent`: build the component again as a new object.
    ReplaceComponent(ComponentId),
    /// `RemoveComponents`: remove the component, erasing its owned state
    /// when `erase`.
    RemoveComponents {
        /// The component.
        component: ComponentId,
        /// Whether its owned state is erased.
        erase: bool,
    },
    /// `Restart`: stop and start the component without reconstruction.
    Restart(ComponentId),
    /// `Bind`: bind the connection, or bind it again with its new
    /// policy.
    Bind(EdgeDefinition),
    /// `Unbind`: unbind the connection.
    Unbind(EdgeDefinition),
    /// `PutResource`: declare and construct a resource.
    PutResource(ResourceId),
    /// `RebindResource`: construct the resource again.
    RebindResource(ResourceId),
    /// `RemoveResource`: release and remove the resource.
    RemoveResource(ResourceId),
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
            .chain(&plan.beside)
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

/// The mutations the controller executed.
///
/// # Errors
///
/// Those that left no effect among the recorded steps.
pub fn executed(transition: &Transition<'_>) -> Result<BTreeSet<MutationIntent>, Vec<String>> {
    let before = &transition.before.topology;
    let found: BTreeSet<_> = committed(transition.steps)
        .into_iter()
        .flat_map(|(_, plan)| plan_intents(plan, before))
        .collect();
    let mut problems = Vec::new();
    effects(transition, &found, &mut problems);
    if problems.is_empty() {
        Ok(found)
    } else {
        Err(problems)
    }
}

/// Requires each executed mutation to have left its effect.
fn effects(
    transition: &Transition<'_>,
    found: &BTreeSet<MutationIntent>,
    problems: &mut Vec<String>,
) {
    let steps = transition.steps;
    let observed = transition.observed;
    let settled = transition.settled;
    // A component that is never attempted (waiting for a dependency or a
    // component type) is not created, and a connection one of whose endpoints is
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
    for intent in found {
        let effect =
            match intent {
                MutationIntent::PutComponent(id) | MutationIntent::ReplaceComponent(id) => {
                    launched(id, &|operation| {
                        matches!(
                            operation,
                            ComponentOperation::Create | ComponentOperation::Stage
                        )
                    }) || waiting(id)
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
    /// Of a subscriber and its producer that one commit removes, the subscriber is stopped
    /// and disposed first.
    SubscribersRemovedFirst,
    /// The new object of a replaced component is built beside the old one after the commit,
    /// and after every resource that it needs is there: the old one works until then.
    /// Then the component is stopped, the two are exchanged, and it is started; the old
    /// object is disposed after that start. So it is too when the component gets other ports,
    /// another flow or other inputs. An open change builds it before the commit, and at its
    /// put-back nothing is built: the object from before comes back.
    ReplacedIsBuiltBeforeItStops,
    /// The object that a switch of an open change replaced is disposed only when the change
    /// has ended.
    KeptUntilTheChangeEnds,
    /// A component whose new object cannot be built beside the old one is retired before the
    /// commit, and created again after it: it has no object, a resource of that object leaves
    /// or is replaced, or its role changes. New settings that wait are no such reason, and
    /// neither is another place in the flow.
    NotBuiltBesideRetiresFirst,
    /// A restarted component is stopped before it starts again, and an
    /// update is applied after its commit.
    RestartAndUpdateOrder,
    /// The directives run after the commit, in their accepted order.
    DirectivesAfterCommit,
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
        |step| matches!(step, Step::Launched { component, operation: ComponentOperation::Create | ComponentOperation::Stage } if component == id),
    )
}

fn retirements(steps: &[Step], id: &ComponentId, reason: DisposeReason) -> Vec<usize> {
    positions(steps, |step| {
        matches!(step, Step::Launched { component, operation:
            ComponentOperation::Dispose(Some((retired, _))) | ComponentOperation::Stop(Some((retired, _))) }
            if component == id && *retired == reason)
    })
}

/// Checks each exchange of two objects: where the one that came is from, and when the one that
/// it replaced goes. `was_running` says it of a component before the steps.
///
/// An open change builds its objects before its commit, and it keeps what they replace.
pub fn exchanges(steps: &[Step], was_running: impl Fn(&ComponentId) -> bool) -> Vec<Violation> {
    let commits = committed(steps);
    let mut violations = Vec::new();
    let mut violate = |rule: Rule, detail: String| violations.push(Violation { rule, detail });
    let is_exchanged = |step: &Step, id: &ComponentId| matches!(step, Step::Exchanged { component, .. } if component == id);
    for (at, plan) in &commits {
        for id in &plan.beside {
            let end = commits.iter().find(|(next, next_plan)| {
                let changed = [&next_plan.beside, &next_plan.replace, &next_plan.remove];
                next > at && changed.iter().any(|changed| changed.contains(id))
            });
            let end = end.map_or(steps.len(), |(next, _)| *next);
            let launches = |from: usize, wanted: &dyn Fn(ComponentOperation) -> bool| {
                position(&steps[..end], from, |step| {
                    matches!(step, Step::Launched { component, operation }
                        if component == id && wanted(*operation))
                })
            };
            let found = position(&steps[..end], *at, |step| is_exchanged(step, id));
            let Some((exchanged, exchange)) = found.and_then(|at| match &steps[at] {
                Step::Exchanged { exchange, .. } => Some((at, *exchange)),
                _ => None,
            }) else {
                continue;
            };
            let is_stage = |operation| operation == ComponentOperation::Stage;
            let is_stop = |operation| matches!(operation, ComponentOperation::Stop(_));
            let is_wrong = match exchange {
                Exchange::New | Exchange::KeepsTheOld => {
                    // The build of an open change comes before its commit.
                    let from = match exchange {
                        Exchange::New => *at,
                        _ => 0,
                    };
                    let staged = launches(from, &is_stage);
                    let stopped = staged.and_then(|staged| launches(staged, &is_stop));
                    stopped.is_none_or(|stopped| stopped > exchanged)
                }
                // Nothing is built for it.
                Exchange::ComesBack => {
                    launches(*at, &is_stage).is_some_and(|staged| staged < exchanged)
                }
            };
            if is_wrong {
                violate(
                    Rule::ReplacedIsBuiltBeforeItStops,
                    format!("{id} exchanged at {exchanged} ({exchange:?}), after its commit at {at}, without its build beside and its stop, or with a build for the object that came back"),
                );
            }
            let goes = |from: usize| {
                launches(from, &|operation| {
                    operation == ComponentOperation::Discard { replaced: true }
                })
            };
            if exchange == Exchange::KeepsTheOld {
                let until = position(&steps[..end], exchanged, |step| {
                    matches!(step, Step::ChangeEnded)
                });
                let gone = goes(exchanged);
                if gone.is_some_and(|gone| until.is_none_or(|until| gone < until)) {
                    violate(
                        Rule::KeptUntilTheChangeEnds,
                        format!("the kept object of {id} disposed at {gone:?}, and the change ended at {until:?}"),
                    );
                }
                continue;
            }
            let disposed = goes(*at);
            let started = launches(exchanged, &|operation| {
                operation == ComponentOperation::Start
            });
            let is_early = disposed.is_some_and(|disposed| {
                disposed < exchanged
                    || was_running(id) && started.is_some_and(|started| disposed < started)
            });
            if is_early {
                violate(
                    Rule::ReplacedIsBuiltBeforeItStops,
                    format!(
                        "the old object of {id} disposed at {disposed:?}, exchanged at {exchanged}, started at {started:?}"
                    ),
                );
            }
        }
    }
    violations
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
                | ComponentOperation::Stage
                | ComponentOperation::Reconfigure
                | ComponentOperation::Start
        ) {
            continue;
        }
        for resource in needs(after, component) {
            let events = positions(
                steps,
                |step| matches!(step, Step::Constructed(r) | Step::Released(r) if r == &resource),
            );
            if events.is_empty() {
                continue;
            }
            let pending = match events.iter().rev().find(|at| **at < index) {
                None => true,
                Some(at) => matches!(steps[*at], Step::Released(_)),
            };
            if pending {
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

    // Producers before subscribers.
    let built_by = |id: &ComponentId, plan: &CommittedPlan| {
        [&plan.create, &plan.replace, &plan.beside]
            .iter()
            .any(|built| built.contains(id))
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
    }

    // Remove: in each commit, the components it removes are retired
    // subscribers before producers.
    for (position_in, (at, _)) in commits.iter().enumerate() {
        let previous = position_in
            .checked_sub(1)
            .map_or(0, |previous| commits[previous].0);
        let retired = |id: &ComponentId| {
            positions(steps, |step| {
                matches!(step, Step::Launched { component, operation:
                    ComponentOperation::Dispose(Some((reason, _))) | ComponentOperation::Stop(Some((reason, _))) }
                    if component == id && *reason == DisposeReason::Removal)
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
        }
    }

    // Replace: build beside, stop, exchange, start, dispose of the old object.
    for violation in exchanges(steps, |id| running(transition.observed, id)) {
        violate(violation.rule, violation.detail);
    }

    // A replaced component that is not built beside: retire before the commit, create after
    // it; restart: stop,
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
                    Rule::NotBuiltBesideRetiresFirst,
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
                    Rule::NotBuiltBesideRetiresFirst,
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
    // The change's own commit is the first, unless it changes nothing; a
    // directive runs in a later one.
    if let Some(change) = transition.change {
        let directives = accepted_directives(change)
            .into_iter()
            .filter_map(|directive| match directive.action {
                DirectiveAction::Restart => Some(MutationIntent::Restart(directive.component_id)),
                // A new object is a plan of the change itself.
                DirectiveAction::Replace | DirectiveAction::BeginAgain | DirectiveAction::Erase => {
                    None
                }
            });
        let main = (!change.operations.is_empty())
            .then(|| commits.first().map(|(at, _)| *at))
            .flatten();
        let mut last = main;
        for intent in directives {
            if let Some((at, _)) = commits.iter().find(|(at, plan)| {
                last.is_none_or(|last| *at > last) && plan_intents(plan, before).contains(&intent)
            }) {
                last = Some(*at);
            } else if let Some(main) = main {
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
