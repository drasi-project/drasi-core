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

//! Live additions: deferred creation and accepting new members into a running graph.

use super::*;

impl Operations {
    // INVARIANT: declared component
    #[allow(clippy::expect_used)]
    pub(super) fn defer_creation(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        waiting: Vec<crate::graph::DependencyWait>,
    ) -> CreationOutcome {
        self.pending_creation.insert(index, operation);
        let id = graph.nodes[index].descriptor.id();
        let current = graph.observed();
        // A component that waits before it has an initialized object is
        // Pending; one that waits with that object is Blocked
        // (`spec/component_state.qnt`). An object that a program supplied and
        // the graph has not initialized yet is not one.
        let built = graph.components[index]
            .take()
            .is_ok_and(|lease| lease.initialized && !lease.disposed);
        let realization = if built {
            RealizationState::Blocked
        } else {
            RealizationState::Pending
        };
        let unchanged = current.components[id].realization == realization
            && current.components[id].deferred != built
            && current.components[id].waiting_for == waiting;
        let outcome = CreationOutcome::Blocked {
            dependencies: waiting
                .iter()
                .filter_map(|dependency| match dependency {
                    crate::graph::DependencyWait::Component { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
            resources: waiting
                .iter()
                .filter_map(|dependency| match dependency {
                    crate::graph::DependencyWait::Resource { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
        };
        if !unchanged {
            update(graph, |state| {
                let node = state.components.get_mut(id).expect("declared component");
                node.realization = realization;
                node.deferred = !built;
                node.waiting_for = waiting;
                node.transition_time = Utc::now();
                if let Some(report) = &mut state.deployment {
                    let report = Arc::make_mut(report);
                    report.components.insert(id.clone(), outcome.clone());
                    report.summary = OperationSummary::CompletedWithFailures;
                }
            });
        }
        outcome
    }

    pub(super) fn advance_additions(&mut self, graph: &Graph) -> GraphResult<()> {
        for (index, driver) in std::mem::take(&mut self.parked_controls) {
            self.control_quiescing.remove(&index);
            if graph.ids.get(driver.control.id()) == Some(&index)
                && graph.components[index].generation == driver.control.generation()
                && graph.components[index].damage().is_none()
            {
                if let Err(error) = self.launch_control(graph, index, driver) {
                    self.complete_control(
                        graph,
                        ControlCompletion {
                            component: graph.components[index].id.clone(),
                            generation: graph.components[index].generation,
                            result: Ok(Err(error.into())),
                            next: None,
                        },
                    );
                }
            }
        }
        if graph.retirement_active() {
            return Ok(());
        }
        let pending =
            if self.creation_dirty || self.creation_revision != Some(graph.snapshot.revision) {
                self.creation_dirty = false;
                self.creation_revision = Some(graph.snapshot.revision);
                std::mem::take(&mut self.pending_creation)
            } else {
                BTreeMap::new()
            };
        // Producers are created before their subscribers (7.7): in data order,
        // a subscriber stays pending, waiting for them, while producers it reads
        // are being created, so it is built against them. A producer waiting
        // for a dependency of its own does not hold it.
        let mut creating: BTreeSet<ComponentId> = self
            .active
            .iter()
            .filter(|(_, active)| active.operation == Operation::Create)
            .map(|(index, _)| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let position: BTreeMap<usize, usize> = graph
            .order
            .iter()
            .enumerate()
            .map(|(position, index)| (*index, position))
            .collect();
        let mut pending: Vec<(usize, Operation)> = pending.into_iter().collect();
        pending.sort_by_key(|(index, _)| (position.get(index).copied(), *index));
        for (index, operation) in pending {
            let id = graph.nodes[index].descriptor.id();
            if graph.ids.get(id) != Some(&index)
                || graph.observed().components[id].failure.is_some()
            {
                continue;
            }
            if self.active.contains_key(&index)
                || self.conflicts(&BTreeSet::from([index]), true)
                || self
                    .reconciliation
                    .as_ref()
                    .is_some_and(|reservation| reservation.components.contains(id))
            {
                self.pending_creation.insert(index, operation);
                creating.insert(id.clone());
                continue;
            }
            let waiting = creation_dependencies(graph, index);
            if !waiting.is_empty() {
                self.defer_creation(graph, index, operation, waiting);
                continue;
            }
            let producers: BTreeSet<&ComponentId> = graph
                .snapshot
                .edges
                .iter()
                .map(|edge| {
                    (
                        &edge.definition.from.component,
                        &edge.definition.to.component,
                    )
                })
                .chain(
                    graph
                        .snapshot
                        .subscriptions
                        .iter()
                        .map(|(from, to)| (from, to)),
                )
                .filter(|(from, to)| *to == id && *from != id && creating.contains(*from))
                .map(|(from, _)| from)
                .collect();
            if !producers.is_empty() {
                let waiting: Vec<_> = producers
                    .into_iter()
                    .map(|producer| crate::graph::DependencyWait::Component {
                        id: producer.clone(),
                    })
                    .collect();
                creating.insert(id.clone());
                self.pending_creation.insert(index, operation);
                let current = &graph.observed().components[id];
                if !current.build_queued() || current.waiting_for != waiting {
                    update(graph, |state| {
                        // INVARIANT: declared component
                        #[allow(clippy::expect_used)]
                        let node = state.components.get_mut(id).expect("declared component");
                        node.realization = RealizationState::Pending;
                        node.deferred = false;
                        node.waiting_for = waiting;
                        node.transition_time = Utc::now();
                    });
                }
                continue;
            }
            if let Err(error) = self
                .attach_control(graph, index)
                .and_then(|_| self.launch(graph, index, operation))
            {
                let failure = failure(error, FailurePhase::Creation);
                super::publish_creating_if_pending(graph, id);
                update(graph, |state| {
                    // INVARIANT: declared component; ready component
                    #[allow(clippy::expect_used)]
                    let node = state.components.get_mut(id).expect("declared component");
                    node.realization = RealizationState::CreationFailed;
                    node.failure = Some(failure);
                });
            } else {
                creating.insert(id.clone());
            }
        }
        let newly_ready: Vec<_> = graph
            .observed()
            .components
            .iter()
            .filter(|(id, node)| {
                !node.started
                    && node.failure.is_none()
                    && matches!(
                        node.lifecycle,
                        ComponentLifecycle::Starting | ComponentLifecycle::Running
                    )
                    && graph.ids.get(*id).is_some_and(|index| {
                        self.active
                            .get(index)
                            .is_some_and(|active| active.operation == Operation::Process)
                    })
                    && graph.components[graph.ids[*id]]
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire)
                    && (!graph.components[graph.ids[*id]]
                        .requires_readiness
                        .load(std::sync::atomic::Ordering::Acquire)
                        || graph.peers.is_ready(id, node.generation))
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !newly_ready.is_empty() {
            update(graph, |state| {
                for id in &newly_ready {
                    // INVARIANT: declared component; ready component
                    #[allow(clippy::expect_used)]
                    let node = state.components.get_mut(id).expect("ready component");
                    node.started = true;
                    node.lifecycle = ComponentLifecycle::Running;
                }
            });
            for id in newly_ready {
                self.notify_availability(
                    graph.ids[&id],
                    crate::graph::ControlNotification::Available,
                );
            }
        }
        let connecting = connecting(graph, self);
        let eligible = |index: &usize| {
            let id = graph.nodes[*index].descriptor.id();
            let observed = graph.observed();
            graph.ids.get(id) == Some(index)
                && observed.components[id].realization == RealizationState::Created
                && observed.components[id].failure.is_none()
                && !connecting.contains(id)
                && !graph.deferred_activation.contains(id)
                && !self.conflicts(&BTreeSet::from([*index]), true)
                && binding_dependencies(graph, id).is_empty()
                && !awaits(graph, id)
                && !graph.snapshot.edges.iter().any(|edge| {
                    edge.definition.to.component == *id
                        && edge.policy.activation == ActivationCoupling::RequiresRunning
                        && observed.components[&edge.definition.from.component].lifecycle
                            != ComponentLifecycle::Running
                })
                && self.readiness_satisfied(graph, id)
        };
        let mut guarded: Vec<_> = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| {
                intent
                    .cancellation
                    .as_ref()
                    .is_some_and(|guard| guard.is_cancelled() || eligible(index))
            })
            .map(|(index, intent)| (*index, intent.clone()))
            .collect();
        let guarded_indices: BTreeSet<_> = guarded.iter().map(|(index, _)| *index).collect();
        // Subscribers start before their producers (7.7).
        guarded.sort_by_key(|(index, _)| {
            std::cmp::Reverse(graph.order.iter().position(|ordered| ordered == index))
        });
        let force = self.pending_auto_start.iter().any(|(index, intent)| {
            intent.cancellation.is_none() && intent.force && eligible(index)
        });
        let ready: BTreeSet<_> = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| {
                intent.cancellation.is_none() && intent.force == force && eligible(index)
            })
            .map(|(index, _)| *index)
            .collect();
        self.pending_auto_start.retain(|index, _| {
            let id = graph.nodes[*index].descriptor.id();
            graph.ids.get(id) == Some(index)
                && !ready.contains(index)
                && !guarded_indices.contains(index)
        });
        for (index, intent) in guarded {
            if !intent
                .cancellation
                .as_ref()
                .is_some_and(|guard| guard.is_cancelled())
            {
                self.begin_start_with_cancellation(
                    graph,
                    BTreeSet::from([index]),
                    None,
                    intent.force,
                    intent.cancellation,
                );
            }
        }
        if !ready.is_empty() {
            self.begin_start(graph, ready, None, force);
        }
        Ok(())
    }

    pub(super) fn readiness_satisfied(&self, graph: &Graph, id: &ComponentId) -> bool {
        !graph.snapshot.readiness_required.contains(id)
            || ((graph
                .snapshot
                .edges
                .iter()
                .any(|edge| edge.definition.from.component == *id)
                || graph
                    .snapshot
                    .control_connections
                    .iter()
                    .chain(graph.snapshot.subscriptions.iter())
                    .any(|(from, _)| from == id))
                && graph.peers.downstream_ready(id))
    }

    pub(super) fn notify_availability(
        &self,
        index: usize,
        notification: crate::graph::ControlNotification,
    ) {
        if let Some(control) = self.peer_controls.get(&index) {
            if let Err(error) = control.publish_status(
                crate::graph::ControlDirection::Upstream,
                notification.clone(),
            ) {
                log::warn!(
                    "Upstream availability notification failed for {}: {error}",
                    control.id()
                );
            }
            if let Err(error) =
                control.publish_status(crate::graph::ControlDirection::Downstream, notification)
            {
                log::warn!(
                    "Peer availability notification failed for {}: {error}",
                    control.id()
                );
            }
        }
    }
}

pub(super) fn accept_addition(
    graph: &mut Graph,
    operations: &mut Operations,
    addition: super::super::ComponentAddition,
    created: bool,
    management_access: bool,
    reply: oneshot::Sender<GraphResult<(ComponentId, ComponentGeneration)>>,
) {
    let validation_error = addition.bindings.validation_error.clone();
    let deferred = addition.bindings.defer_activation;
    let activate = addition.definition.lifecycle.auto_start && !deferred;
    let mut pending = Some(addition);
    let permission = configuration_access(graph, management_access).and_then(|_| {
        // INVARIANT: pending addition; added component; rejected addition retains ownership
        #[allow(clippy::expect_used)]
        let definition = &pending.as_ref().expect("pending addition").definition;
        graph.check_component_identity(definition.descriptor.id(), &definition.name)?;
        graph.check_identity_admission(definition.descriptor.id(), created)?;
        // INVARIANT: pending addition; added component; rejected addition retains ownership
        #[allow(clippy::expect_used)]
        if !management_access
            && (graph.protected_components.contains(addition_id(&pending))
                || pending
                    .as_ref()
                    .expect("pending addition")
                    .resources
                    .iter()
                    .any(|resource| graph.protected_resources.contains(&resource.id))
                || pending
                    .as_ref()
                    .expect("pending addition")
                    .bindings
                    .resources
                    .keys()
                    .any(|id| graph.protected_resources.contains(id)))
        {
            Err(topology("component configuration is managed by DrasiLib"))
        } else {
            Ok(())
        }
    });
    match permission.and_then(|_| super::super::addition::insert(graph, &mut pending)) {
        Ok((index, id, generation)) => {
            if deferred {
                graph.deferred_activation.insert(id.clone());
            }
            if activate {
                operations.pending_auto_start.insert(index, false.into());
            }
            let setup = operations
                .attach_control(graph, index)
                .and_then(|_| operations.refresh_connections(graph))
                .and_then(|_| match validation_error {
                    Some(cause) => Err(GraphError::Reported { cause }),
                    None => {
                        let waiting = creation_dependencies(graph, index);
                        if waiting.is_empty() {
                            operations.launch(graph, index, Operation::Create)
                        } else {
                            operations.defer_creation(graph, index, Operation::Create, waiting);
                            Ok(())
                        }
                    }
                });
            if let Err(error) = setup {
                let phase = super::super::addition::creation_phase(&error);
                let failure = failure(error, phase);
                super::publish_creating_if_pending(graph, &id);
                update(graph, |state| {
                    // INVARIANT: pending addition; added component; rejected addition retains ownership
                    #[allow(clippy::expect_used)]
                    let node = state.components.get_mut(&id).expect("added component");
                    node.realization = RealizationState::CreationFailed;
                    node.failure = Some(failure);
                });
            }
            let _ = reply.send(Ok((id, generation)));
        }
        Err(error) => {
            // INVARIANT: pending addition; added component; rejected addition retains ownership
            #[allow(clippy::expect_used)]
            let addition = super::super::addition::RejectedAddition::new(
                pending.take().expect("rejected addition retains ownership"),
            );
            let mut rejected = graph.rejected_additions.lock_recover();
            rejected.retain(|addition| !addition.complete());
            rejected.push(addition.clone());
            let _ = reply.send(Err(GraphError::AdditionRejected {
                cause: Box::new(error),
                addition,
            }));
        }
    }
}
