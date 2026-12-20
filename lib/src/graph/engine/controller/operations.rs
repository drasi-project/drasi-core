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

//! The controller's operation groups and the reservations that serialise them.

use super::*;

#[derive(Default)]
pub(super) struct Operations {
    #[cfg(test)]
    pub(super) source_schema_capture_test_gate: Option<(
        ComponentId,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    )>,
    pub(super) lifecycle_contexts: BTreeMap<usize, crate::observability::ExecutionContext>,
    pub(super) futures: FuturesUnordered<BoxFuture<'static, Completion>>,
    pub(super) active: BTreeMap<usize, Active>,
    pub(super) starting: Vec<Starting>,
    pub(super) suspended_starts: BTreeSet<usize>,
    pub(super) stopping: Vec<Stopping>,
    pub(super) draining: Vec<Draining>,
    pub(super) next_drain: u64,
    pub(super) drain_futures: FuturesUnordered<BoxFuture<'static, DrainCompletion>>,
    /// Handle starts and stops waiting for a conflicting operation, in arrival order.
    pub(super) handle_requests: VecDeque<PendingHandleRequest>,
    pub(super) stop_after_abort: BTreeSet<usize>,
    /// A dispose of a started object runs as two operations, so that each
    /// hook runs in its own state: the Stop first, then the Dispose that
    /// this map holds for the component, with its retirement.
    pub(super) dispose_after_stop: BTreeMap<usize, Option<Retirement>>,
    pub(super) propagated_stop: BTreeSet<usize>,
    /// The members of `propagated_stop` that failed themselves: a failure
    /// of a started component goes through Stopping, and the component is
    /// Failed when its `stop` hook has returned.
    pub(super) failure_stop: BTreeSet<usize>,
    pub(super) exhausted: BTreeSet<usize>,
    pub(super) quiescing: BTreeSet<usize>,
    pub(super) paused: BTreeSet<usize>,
    pub(super) resume_after_quiesce: BTreeSet<usize>,
    pub(super) invalidated_bindings: BTreeSet<usize>,
    pub(super) control_futures: FuturesUnordered<BoxFuture<'static, ControlCompletion>>,
    pub(super) control_handlers:
        BTreeMap<usize, watch::Sender<Option<Arc<dyn crate::graph::ControlHandler>>>>,
    pub(super) peer_controls: BTreeMap<usize, crate::graph::ComponentControl>,
    pub(super) control_aborts: BTreeMap<usize, AbortHandle>,
    pub(super) control_quiescing: BTreeSet<usize>,
    pub(super) parked_controls: BTreeMap<usize, PeerDriver>,
    pub(super) pending_creation: BTreeMap<usize, Operation>,
    pub(super) creation_revision: Option<GraphRevision>,
    pub(super) creation_dirty: bool,
    pub(super) resource_revision: Option<GraphRevision>,
    pub(super) resources_dirty: bool,
    pub(super) binding_revision: Option<GraphRevision>,
    pub(super) bindings_dirty: bool,
    pub(super) pending_auto_start: BTreeMap<usize, PendingActivation>,
    pub(super) connection_generations:
        BTreeMap<(ComponentId, ComponentId), BTreeMap<super::super::EdgeDefinition, u64>>,
    pub(super) reconciliation: Option<ReconciliationReservation>,
    pub(super) retirements: FuturesUnordered<BoxFuture<'static, RetirementCompletion>>,
    pub(super) retiring: BTreeSet<usize>,
    /// The graph is stopping for shutdown and is never restarted.
    pub(super) terminal_stop: bool,
}

pub(super) struct ReconciliationReservation {
    pub(super) components: BTreeSet<ComponentId>,
    pub(super) resources: BTreeSet<super::super::ResourceId>,
    pub(super) resource_instances: Vec<super::super::specification::ResourceScopeIdentity>,
    pub(super) committed: bool,
}

impl ReconciliationReservation {
    pub(super) fn permits(&self, graph: &Graph, command: &Command) -> bool {
        let disjoint = |selection: &GraphSelection| {
            select(graph, selection).map_or(true, |selected| {
                selected.iter().all(|index| {
                    !self
                        .components
                        .contains(graph.nodes[*index].descriptor.id())
                })
            })
        };
        let observed = graph.observed();
        let stoppable = |id: &ComponentId| {
            !self.components.contains(id)
                || self.committed
                    && observed
                        .components
                        .get(id)
                        .is_some_and(|node| !node.started)
        };
        match command {
            Command::RetiredResources(_)
            | Command::RecoveryReport { .. }
            | Command::Preview { .. }
            | Command::Health { .. }
            | Command::ObserveResources { .. }
            | Command::ObservePlugin { .. }
            | Command::ProtectComponents { .. } => true,
            #[cfg(test)]
            Command::AutoStart => true,
            #[cfg(test)]
            Command::SourceSchemaCaptureTestGate { .. } => true,
            Command::ForceCancel { .. } => true,
            Command::Start { selection, .. } | Command::Quiesce { selection, .. } => {
                disjoint(selection)
            }
            Command::Stop { selection, .. } => select(graph, selection).map_or(true, |selected| {
                selected
                    .iter()
                    .all(|index| stoppable(graph.nodes[*index].descriptor.id()))
            }),
            Command::HandleStart { component, .. } | Command::ControlHandler { component, .. } => {
                !self.components.contains(component)
            }
            Command::HandleStop { component, .. } => stoppable(component),
            Command::ControlConnections {
                subscriber: Some((component, generation)),
                connections,
                subscriptions: true,
                ..
            } => {
                observed.components.get(component).is_some_and(|node| {
                    node.generation == *generation && node.realization == RealizationState::Creating
                }) && (self.committed
                    || !self.components.contains(component)
                        && connections
                            .iter()
                            .all(|(from, _)| !self.components.contains(from)))
            }
            Command::StartMembers { members, .. } => {
                members.keys().all(|id| !self.components.contains(id))
            }
            Command::StopMembers { members, .. } => members.keys().all(stoppable),
            Command::Add { addition, .. } => {
                let reserved = |id: &super::super::ResourceId| {
                    self.resources.contains(id)
                        || graph.resource_handles.get(id).is_some_and(|handle| {
                            self.resource_instances
                                .iter()
                                .any(|identity| identity.matches(handle))
                        })
                };
                let dependencies_clear = match &addition.definition.construction {
                    super::super::ComponentConstruction::Factory(specification) => {
                        specification
                            .dependencies
                            .values()
                            .flatten()
                            .all(|id| !reserved(id))
                            && specification
                                .configuration
                                .values()
                                .all(|value| !value.resources().into_iter().any(reserved))
                    }
                    super::super::ComponentConstruction::External { .. } => true,
                };
                self.committed
                    && !self
                        .components
                        .contains(addition.definition.descriptor.id())
                    && addition
                        .resources
                        .iter()
                        .all(|resource| !self.resources.contains(&resource.id))
                    && addition.bindings.resources.keys().all(|id| !reserved(id))
                    && dependencies_clear
                    && (!self
                        .resources
                        .iter()
                        .any(|id| graph.tasks.resources.contains(id))
                        || addition.bindings.resources.is_empty())
                    && addition.bindings.resources.values().all(|handle| {
                        !self
                            .resource_instances
                            .iter()
                            .any(|identity| identity.matches(handle))
                            && !graph.resource_handles.iter().any(|(id, current)| {
                                self.resources.contains(id)
                                    && (current.same_instance(handle)
                                        || super::super::resources::same_provider(current, handle))
                            })
                    })
            }
            _ => false,
        }
    }
}

impl Operations {
    pub(super) fn dependencies_changed(&mut self) {
        self.creation_dirty = true;
        self.resources_dirty = true;
        self.bindings_dirty = true;
    }

    pub(super) fn complete_retirement(
        &mut self,
        graph: &Graph,
        completion: RetirementCompletion,
    ) -> GraphResult<()> {
        let RetirementCompletion { slot, result } = completion;
        if let Err(error) = &result {
            log::error!("Retained retirement failed: {error}");
            let mut affected = self.retiring.clone();
            if let Some(slot) = slot {
                if let Some(index) = graph
                    .ids
                    .get(&slot.id)
                    .filter(|index| Arc::ptr_eq(&graph.components[**index], &slot))
                {
                    affected.insert(*index);
                }
            }
            for index in &affected {
                if graph.components[*index].damage().is_some() {
                    if let Some(active) = self.active.get(index) {
                        if !active.operation.is_cleanup() {
                            active.abort.abort();
                            self.stop_after_abort.insert(*index);
                        }
                    }
                    if let Some(abort) = self.control_aborts.get(index) {
                        abort.abort();
                    }
                    self.propagated_stop.insert(*index);
                }
            }
            // The stop of each damaged component follows: one that is
            // started, or that already stops, is Failed when that stop has
            // returned (`spec/component_state.qnt`).
            for index in &affected {
                let slot = &graph.components[*index];
                if slot.damage().is_some() {
                    super::publish_stopping_if_started(graph, &slot.id);
                }
            }
            update(graph, |state| {
                for index in &affected {
                    let slot = &graph.components[*index];
                    if let Some(cause) = slot.damage() {
                        if let Some(node) = state.components.get_mut(&slot.id) {
                            node.failure = Some(failure(
                                GraphError::Reported { cause },
                                FailurePhase::Removal,
                            ));
                            if node.realization != RealizationState::Created
                                || node.lifecycle != ComponentLifecycle::Stopping
                            {
                                node.lifecycle = ComponentLifecycle::Failed;
                            }
                            node.health = ComponentHealth::Unavailable;
                        }
                    }
                }
            });
            for index in affected {
                if graph.components[index].damage().is_some() {
                    if let Err(error) = self.propagate(graph, index) {
                        log::error!("Cannot propagate retirement quarantine: {error}");
                    }
                }
            }
        }
        result
    }

    /// Whether a lifecycle group or retirement reserves any of `selected`.
    ///
    /// A start group reserves only members it has yet to settle or whose
    /// `Start` is still running. Settled members (blocked, not created, already
    /// running) wait for their own later activation, so an unfinished sibling's
    /// Start, possibly waiting on those members, must not keep them reserved.
    pub(super) fn conflicts(&self, selected: &BTreeSet<usize>, starts: bool) -> bool {
        !selected.is_disjoint(&self.retiring)
            || (starts
                && self.starting.iter().any(|group| {
                    selected.iter().any(|index| {
                        group.pending.contains(index)
                            || group.selected.contains(index)
                                && self
                                    .active
                                    .get(index)
                                    .is_some_and(|active| active.operation == Operation::Start)
                    })
                }))
            || self
                .stopping
                .iter()
                .any(|group| !group.selected.is_disjoint(selected))
            || self
                .draining
                .iter()
                .any(|group| group.feedback.is_some() || !group.selected.is_disjoint(selected))
    }
}
