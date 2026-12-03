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

pub(in crate::graph::engine) fn initial_observations(snapshot: &GraphSnapshot) -> ObservedGraph {
    let now = Utc::now();
    ObservedGraph {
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
                        exhausted: false,
                        started: false,
                        lifecycle_requested: false,
                        skipped_inputs: 0,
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

pub(in crate::graph::engine) fn update(graph: &Graph, change: impl FnOnce(&mut ObservedGraph)) {
    graph
        .observed
        .send_modify(|snapshot| change(Arc::make_mut(snapshot)));
    super::super::registry::publish(graph);
    graph
        .inspector
        .publish(graph.desired.borrow().clone(), graph.observed());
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

pub(in crate::graph::engine) fn failure(
    error: GraphError,
    phase: FailurePhase,
) -> ComponentFailure {
    let phase = match error.underlying() {
        GraphError::Incompatible { phase, .. } => *phase,
        _ => phase,
    };
    ComponentFailure {
        phase,
        disposition: error.failure_disposition(),
        cause: Arc::new(error),
        timestamp: Utc::now(),
    }
}
