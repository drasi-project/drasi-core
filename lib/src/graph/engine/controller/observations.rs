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

//! Building and updating the observed graph that the controller publishes.

use super::*;

pub(in crate::graph::engine) fn initial_observations(
    snapshot: &GraphSnapshot,
    retry_limit: u32,
) -> ObservedGraph {
    let now = Utc::now();
    ObservedGraph {
        retry_limit,
        instance_runs: true,
        began_anew: None,
        revision: snapshot.revision,
        run_epoch: 0,
        components: snapshot
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                (
                    node.descriptor.id().clone(),
                    ObservedComponent {
                        generation: ComponentGeneration(index as u64 + 1),
                        operation: OperationEpoch(0),
                        read_epoch: OperationEpoch(0),
                        revision: snapshot.revision,
                        realization: RealizationState::Pending,
                        lifecycle: ComponentLifecycle::Stopped,
                        health: ComponentHealth::Unknown,
                        failure: None,
                        waiting_for: Vec::new(),
                        deferred: false,
                        exhausted: false,
                        started: false,
                        to_run: starts_automatically(snapshot, node.descriptor.id()),
                        skipped_inputs: 0,
                        retries: 0,
                        transition_time: now,
                    },
                )
            })
            .collect(),
        relationships: snapshot
            .edges
            .iter()
            .map(|edge| &edge.definition)
            .chain(
                snapshot
                    .unbound_relationships
                    .iter()
                    .map(|edge| &edge.definition),
            )
            .map(|edge| {
                (
                    edge.clone(),
                    ObservedRelationship {
                        binding: BindingState::Declared,
                        availability: DataAvailability::Unknown,
                        generation: 0,
                        revision: snapshot.revision,
                        failure: None,
                        transition_time: now,
                    },
                )
            })
            .collect(),
        deployment: None,
        retirement_failures: Vec::new(),
        startup: None,
        resources: snapshot
            .resources
            .keys()
            .map(|id| {
                (
                    id.clone(),
                    ObservedResource {
                        realization: ResourceRealization::Pending,
                        revision: snapshot.revision,
                        generation: 1,
                        transition_time: now,
                        failure: None,
                    },
                )
            })
            .collect(),
    }
}

/// A failure that comes long enough after the graph's last retry of a
/// component starts the count of its own retries again (`ranWithoutFailure`
/// in `spec/component_state.qnt`). Applied to every publication, so that
/// [`ObservedComponent::retries`] is the one count that the controller and
/// the readers of the graph's change status compare with the limit.
fn restart_retry_counts(graph: &Graph, observed: &mut ObservedGraph) {
    for (id, retried) in &graph.retry_times {
        let Some(node) = observed.components.get_mut(id) else {
            continue;
        };
        let ran_without_failure = node.retries != 0
            && node.failure.as_ref().is_some_and(|failure| {
                failure
                    .timestamp
                    .signed_duration_since(*retried)
                    .to_std()
                    .is_ok_and(|elapsed| elapsed >= crate::graph::DEFAULT_RETRY_RESET_AFTER)
            });
        if ran_without_failure {
            node.retries = 0;
        }
    }
}

/// A start or a stop request for a component starts the count of the
/// graph's own retries again (`spec/component_state.qnt`).
pub(in crate::graph::engine) fn reset_retries(graph: &mut Graph, selected: &BTreeSet<usize>) {
    let ids: Vec<ComponentId> = selected
        .iter()
        .map(|index| graph.nodes[*index].descriptor.id().clone())
        .collect();
    for id in &ids {
        graph.retry_times.remove(id);
    }
    let observed = graph.observed();
    if ids.iter().any(|id| {
        observed
            .components
            .get(id)
            .is_some_and(|node| node.retries != 0)
    }) {
        update(graph, |state| {
            for id in &ids {
                if let Some(node) = state.components.get_mut(id) {
                    node.retries = 0;
                }
            }
        });
    }
}

pub(in crate::graph::engine) fn update(graph: &Graph, change: impl FnOnce(&mut ObservedGraph)) {
    let before = graph.observed();
    graph.observed.send_modify(|snapshot| {
        let snapshot = Arc::make_mut(snapshot);
        change(snapshot);
        restart_retry_counts(graph, snapshot);
    });
    component_log::of_the_flow(graph);
    component_log::of_a_change(graph, &before, &graph.observed());
    super::super::registry::publish(graph);
    graph
        .inspector
        .publish(graph.desired.borrow().clone(), graph.observed());
}

/// Publishes `Disposing` for a component that the graph retires while no hook
/// of it is in progress: its object is not started, or it has none.
///
/// The model (`spec/component_state.qnt`) has one path into `Disposing` from
/// a started state: through `Stopping` and `Stopped`. A component whose stop
/// completed without a publication, or whose start was withdrawn before its
/// hook ran, is published as stopped first. A construction in progress is
/// left as it is.
pub(in crate::graph::engine) fn publish_disposing(graph: &Graph, id: &ComponentId) {
    publish_stopping_if_started(graph, id);
    let Some((realization, lifecycle)) = graph
        .observed()
        .components
        .get(id)
        .map(|node| (node.realization, node.lifecycle))
    else {
        return;
    };
    if matches!(
        realization,
        RealizationState::Creating | RealizationState::Disposing
    ) {
        return;
    }
    if realization == RealizationState::Created && lifecycle == ComponentLifecycle::Stopping {
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.lifecycle = ComponentLifecycle::Stopped;
            }
        });
    }
    update(graph, |state| {
        if let Some(node) = state.components.get_mut(id) {
            node.realization = RealizationState::Disposing;
            node.deferred = false;
        }
    });
}

/// Publishes `Creating` for a component with no object whose creation fails
/// before a construction is launched. The model (`spec/component_state.qnt`)
/// reaches `CreationFailed` only from `Creating`.
pub(in crate::graph::engine) fn publish_creating_if_pending(graph: &Graph, id: &ComponentId) {
    let pending = graph
        .observed()
        .components
        .get(id)
        .is_some_and(|node| node.realization == RealizationState::Pending);
    if pending {
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.realization = RealizationState::Creating;
                node.deferred = false;
            }
        });
    }
}

/// Publishes `Stopping` for a built component that is published as started
/// and that stops with no stop operation: a start that was withdrawn or
/// cancelled before its hook ran. The model (`spec/component_state.qnt`)
/// has no path from a started state to `Stopped` or `Failed` but through
/// `Stopping`. Returns whether the component was published as started.
pub(in crate::graph::engine) fn publish_stopping_if_started(
    graph: &Graph,
    id: &ComponentId,
) -> bool {
    let started = graph.observed().components.get(id).is_some_and(|node| {
        node.realization == RealizationState::Created
            && matches!(
                node.lifecycle,
                ComponentLifecycle::Starting
                    | ComponentLifecycle::Running
                    | ComponentLifecycle::Quiescing
                    | ComponentLifecycle::Quiesced
            )
    });
    if started {
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.lifecycle = ComponentLifecycle::Stopping;
            }
        });
    }
    started
}

// INVARIANT: observed component; observed relationship
#[allow(clippy::expect_used)]
pub(in crate::graph::engine) fn mark_cleanup_required(
    observed: &watch::Sender<Arc<ObservedGraph>>,
) {
    observed.send_modify(|snapshot| {
        let snapshot = Arc::make_mut(snapshot);
        for id in snapshot.components.keys().cloned().collect::<Vec<_>>() {
            let node = snapshot
                .components
                .get_mut(&id)
                .expect("observed component");
            if matches!(
                node.lifecycle,
                ComponentLifecycle::Starting
                    | ComponentLifecycle::Running
                    | ComponentLifecycle::Quiescing
                    | ComponentLifecycle::Quiesced
            ) {
                node.lifecycle = ComponentLifecycle::Stopping;
                node.transition_time = Utc::now();
            }
        }
        for id in snapshot.relationships.keys().cloned().collect::<Vec<_>>() {
            let edge = snapshot
                .relationships
                .get_mut(&id)
                .expect("observed relationship");
            if edge.binding == BindingState::Bound {
                edge.binding = BindingState::Draining;
                edge.availability = DataAvailability::Unavailable;
                edge.transition_time = Utc::now();
            }
        }
    });
}

/// Test set-up: publishes the states on the shortest path of the model's
/// table from the component's state to `target`, one publication for each.
///
/// A unit test that needs a component in a given state calls this in place of
/// a write of the state by hand, so that it publishes only changes that the
/// model has (`spec/component_state.qnt`). From Stopped or Blocked the shortest path to
/// Failed is the direct one, of a component that fails at rest (P3): for one that failed
/// while it ran, publish Stopping first.
#[cfg(test)]
#[allow(clippy::expect_used)]
pub(in crate::graph::engine) fn publish_state(
    graph: &Graph,
    id: &ComponentId,
    target: crate::graph::LifecycleState,
) {
    use crate::graph::LifecycleState;
    let from = graph.observed().components[id].state();
    // A breadth-first search of the model's table.
    let mut previous = vec![(from, from)];
    let mut queue = std::collections::VecDeque::from([from]);
    while let Some(state) = queue.pop_front() {
        if state == target {
            break;
        }
        for next in LifecycleState::ALL {
            if state.can_move_to(next) && !previous.iter().any(|(to, _)| *to == next) {
                previous.push((next, state));
                queue.push_back(next);
            }
        }
    }
    let mut path = Vec::new();
    let mut at = target;
    while at != from {
        path.push(at);
        at = previous
            .iter()
            .find(|(to, _)| *to == at)
            .expect("the model has a path to the state")
            .1;
    }
    for state in path.into_iter().rev() {
        let (realization, lifecycle) = match state {
            LifecycleState::Pending => (RealizationState::Pending, ComponentLifecycle::Stopped),
            LifecycleState::Creating => (RealizationState::Creating, ComponentLifecycle::Stopped),
            LifecycleState::Blocked => (RealizationState::Blocked, ComponentLifecycle::Stopped),
            LifecycleState::CreationFailed => (
                RealizationState::CreationFailed,
                ComponentLifecycle::Stopped,
            ),
            LifecycleState::Disposing => (RealizationState::Disposing, ComponentLifecycle::Stopped),
            LifecycleState::Stopped => (RealizationState::Created, ComponentLifecycle::Stopped),
            LifecycleState::Starting => (RealizationState::Created, ComponentLifecycle::Starting),
            LifecycleState::Running => (RealizationState::Created, ComponentLifecycle::Running),
            LifecycleState::Quiescing => (RealizationState::Created, ComponentLifecycle::Quiescing),
            LifecycleState::Quiesced => (RealizationState::Created, ComponentLifecycle::Quiesced),
            LifecycleState::Stopping => (RealizationState::Created, ComponentLifecycle::Stopping),
            LifecycleState::Failed => (RealizationState::Created, ComponentLifecycle::Failed),
        };
        update(graph, |observed| {
            let node = observed.components.get_mut(id).expect("component");
            node.realization = realization;
            node.lifecycle = lifecycle;
            node.waiting_for.clear();
        });
    }
}

pub(in crate::graph::engine) fn failure(
    error: GraphError,
    phase: FailurePhase,
) -> ComponentFailure {
    ComponentFailure {
        phase,
        disposition: error.failure_disposition(),
        cause: Arc::new(error),
        timestamp: Utc::now(),
    }
}

/// Publishes what the components and the data flow say of themselves since the last time.
pub(super) fn publish_changes(graph: &Graph) {
    super::log_the_flow(graph);
    super::super::registry::publish(graph);
}
