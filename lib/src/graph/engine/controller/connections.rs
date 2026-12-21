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

//! Control attachment and connection state of members.

use super::*;

impl Operations {
    pub(super) fn attach_control(&mut self, graph: &Graph, index: usize) -> GraphResult<()> {
        let slot = &graph.components[index];
        if slot.damage().is_some() {
            return Ok(());
        }
        let handler = slot.handler.lock_recover().clone();
        if let Some(control) = self.peer_controls.get(&index) {
            if control.generation() == slot.generation {
                if let Some(handler) = handler {
                    if let Some(handlers) = self.control_handlers.get(&index) {
                        handlers.send_replace(Some(handler));
                    }
                }
                return Ok(());
            }
        }
        let ports = slot.take()?.bootstrap.clone();
        let (control, inbox) = graph.peers.attach(slot.id.clone(), slot.generation)?;
        if let Some(previous) = self.control_aborts.remove(&index) {
            previous.abort();
        }
        let (handlers, handler) = watch::channel(handler);
        self.control_handlers.insert(index, handlers);
        self.peer_controls.insert(index, control.clone());
        self.launch_control(
            graph,
            index,
            PeerDriver {
                plane: graph.peers.clone(),
                control,
                inbox,
                handler,
                ports,
                catalogue: crate::graph::OutputCatalogue::from_publications(
                    graph.registry.subscribe(),
                    graph.state.subscribe(),
                ),
                reads: FuturesUnordered::new(),
            },
        )?;
        Ok(())
    }

    pub(super) fn launch_control(
        &mut self,
        graph: &Graph,
        index: usize,
        driver: PeerDriver,
    ) -> GraphResult<()> {
        let slot = graph.components[index].clone();
        let component = slot.id.clone();
        let generation = slot.generation;
        let identity = super::super::execution::Identity {
            slot,
            epoch: graph.observed().components[&component].operation,
            phase: FailurePhase::Control,
            action: "control notification",
        };
        let (abort, registration) = AbortHandle::new_pair();
        self.control_aborts.insert(index, abort.clone());
        let joined = graph.tasks.controls.spawn(
            identity.clone(),
            abort,
            driver.advance(registration, identity),
        )?;
        self.control_futures.push(
            async move {
                joined.await.unwrap_or_else(|error| ControlCompletion {
                    component,
                    generation,
                    result: Ok(Err(error.into())),
                    next: None,
                })
            }
            .boxed(),
        );
        Ok(())
    }

    pub(super) fn complete_control(&mut self, graph: &Graph, completed: ControlCompletion) {
        let Some(&index) = graph.ids.get(&completed.component) else {
            return;
        };
        if graph.components[index].generation != completed.generation {
            return;
        }
        self.control_aborts.remove(&index);
        if let Some(next) = completed.next {
            if self.control_quiescing.contains(&index) {
                self.parked_controls.insert(index, next);
            } else if graph.components[index].damage().is_none() {
                if let Err(error) = self.launch_control(graph, index, next) {
                    log::error!("Cannot resume component control: {error}");
                }
            }
        }
        if let Ok(Err(source)) = completed.result {
            let error = match source.downcast::<GraphError>() {
                Ok(error) => error,
                Err(source) => GraphError::Component {
                    component: completed.component.clone(),
                    operation: "control notification",
                    source,
                },
            };
            if matches!(error.underlying(), GraphError::Cancelled) {
                return;
            }
            let damaged = error.damages_generation();
            let error = if damaged {
                graph.components[index].preserve_failure(error)
            } else {
                error
            };
            if damaged {
                if let Some(active) = self.active.get(&index) {
                    if !active.operation.is_cleanup() {
                        active.abort.abort();
                        self.stop_after_abort.insert(index);
                    }
                    self.propagated_stop.insert(index);
                }
                if let Some(abort) = self.control_aborts.get(&index) {
                    abort.abort();
                }
            }
            let failure = failure(error, FailurePhase::Control);
            // `propagate` below queues the stop of a damaged component: one
            // that is started, or that already stops, is Failed when that
            // stop has returned (`spec/component_state.qnt`).
            if damaged {
                super::publish_stopping_if_started(graph, &completed.component);
            }
            update(graph, |state| {
                // INVARIANT: the observed state has an entry for every node of this graph.
                #[allow(clippy::expect_used)]
                let node = state
                    .components
                    .get_mut(&completed.component)
                    .expect("component");
                node.health = if damaged {
                    if node.realization != RealizationState::Created
                        || node.lifecycle != ComponentLifecycle::Stopping
                    {
                        node.lifecycle = ComponentLifecycle::Failed;
                    }
                    ComponentHealth::Unavailable
                } else {
                    ComponentHealth::Degraded
                };
                node.failure = Some(failure);
                node.transition_time = Utc::now();
            });
            if damaged {
                if let Err(error) = self.propagate(graph, index) {
                    log::error!("Cannot propagate quarantined control failure: {error}");
                }
            }
        }
    }

    pub(super) fn forget_control(&mut self, index: usize) {
        if let Some(abort) = self.control_aborts.remove(&index) {
            abort.abort();
        }
        self.peer_controls.remove(&index);
        self.control_handlers.remove(&index);
        self.control_quiescing.remove(&index);
        self.parked_controls.remove(&index);
        self.pending_creation.remove(&index);
        self.pending_auto_start.remove(&index);
    }

    pub(super) fn refresh_connections(&mut self, graph: &Graph) -> GraphResult<()> {
        self.refresh_connections_for(graph, &graph.snapshot)
    }

    pub(super) fn refresh_connections_for(
        &mut self,
        graph: &Graph,
        snapshot: &GraphSnapshot,
    ) -> GraphResult<()> {
        let observed = graph.observed();
        let mut current: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
        for edge in snapshot.edges.iter() {
            current
                .entry((
                    edge.definition.from.component.clone(),
                    edge.definition.to.component.clone(),
                ))
                .or_default()
                .insert(
                    edge.definition.clone(),
                    observed
                        .relationships
                        .get(&edge.definition)
                        .map_or(0, |state| state.generation),
                );
        }
        for pair in snapshot
            .control_connections
            .iter()
            .chain(snapshot.subscriptions.iter())
        {
            current.entry(pair.clone()).or_default();
        }
        let rebound: Vec<_> = current
            .iter()
            .filter(|(pair, bindings)| {
                self.connection_generations
                    .get(*pair)
                    .is_some_and(|previous| previous != *bindings)
            })
            .map(|(pair, _)| pair.clone())
            .collect();
        graph
            .peers
            .sync_connections(current.keys().cloned(), rebound)?;
        self.connection_generations = current;
        Ok(())
    }
}
