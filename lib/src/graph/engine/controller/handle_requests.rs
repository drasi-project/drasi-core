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

//! Start and stop requests from component handles, queued behind conflicting work.

use super::*;

/// Generation-fenced lifecycle requests waiting behind conflicting work.
/// Requests for the same component begin in arrival order.
pub(super) enum HandleRequest {
    Start {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    StartMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    Stop {
        component: ComponentId,
        generation: ComponentGeneration,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    StopMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
}

impl HandleRequest {
    pub(super) fn components(&self) -> BTreeSet<ComponentId> {
        match self {
            Self::Start { component, .. } | Self::Stop { component, .. } => {
                BTreeSet::from([component.clone()])
            }
            Self::StartMembers { members, .. } | Self::StopMembers { members, .. } => {
                members.keys().cloned().collect()
            }
        }
    }

    pub(super) fn abandoned(&self) -> bool {
        match self {
            Self::Start { reply, .. } | Self::StartMembers { reply, .. } => reply.is_closed(),
            Self::Stop { reply, .. } | Self::StopMembers { reply, .. } => reply.is_closed(),
        }
    }

    pub(super) fn start_dependencies_settled(
        graph: &Graph,
        operations: &Operations,
        selected: &BTreeSet<usize>,
    ) -> bool {
        let observed = graph.observed();
        let mut pending = selected.iter().copied().collect::<Vec<_>>();
        let mut visited = BTreeSet::new();
        let mut resources = Vec::new();
        while let Some(index) = pending.pop() {
            if !visited.insert(index) {
                continue;
            }
            let id = graph.nodes[index].descriptor.id();
            let waiting = creation_dependencies(graph, index);
            if operations.active.get(&index).is_some_and(|active| {
                matches!(active.operation, Operation::Create | Operation::Reconfigure)
            }) || operations.pending_creation.contains_key(&index) && waiting.is_empty()
            {
                return false;
            }
            if observed.components[id].failure.is_some() {
                continue;
            }
            for wait in waiting {
                match wait {
                    crate::graph::DependencyWait::Component { id } => {
                        pending.extend(graph.ids.get(&id).copied());
                    }
                    crate::graph::DependencyWait::Resource { id } => resources.push(id),
                    _ => {}
                }
            }
            let edges = graph
                .edges
                .values()
                .map(|edge| (&edge.definition, &edge.pipe))
                .chain(
                    graph
                        .snapshot
                        .unbound_relationships
                        .iter()
                        .filter(|edge| edge.policy.required_for_binding)
                        .map(|edge| (&edge.definition, &edge.pipe)),
                );
            for (edge, pipe) in edges {
                let binding = &observed.relationships[edge];
                if (&edge.from.component != id && &edge.to.component != id)
                    || !matches!(
                        binding.binding,
                        BindingState::Declared | BindingState::Binding
                    )
                    || binding.failure.is_some()
                {
                    continue;
                }
                let (Some(from), Some(to)) = (
                    graph.ids.get(&edge.from.component),
                    graph.ids.get(&edge.to.component),
                ) else {
                    continue;
                };
                let endpoints = [*from, *to];
                if endpoints.iter().any(|endpoint| {
                    observed.components[graph.nodes[*endpoint].descriptor.id()]
                        .failure
                        .is_some()
                }) {
                    continue;
                }
                pending.extend(endpoints);
                let dependencies = pipe.resource_dependencies();
                resources.extend(dependencies.keys().cloned());
                // A start reservation must not obstruct an actionable binding.
                if binding.binding == BindingState::Binding
                    || dependencies
                        .keys()
                        .all(|id| graph.resource_handles.contains_key(id))
                        && endpoints.iter().all(|endpoint| {
                            !operations.pending_creation.contains_key(endpoint)
                                && matches!(
                                    observed.components[graph.nodes[*endpoint].descriptor.id()]
                                        .realization,
                                    RealizationState::Created | RealizationState::Blocked
                                )
                        })
                {
                    return false;
                }
            }
        }
        let mut visited = BTreeSet::new();
        while let Some(id) = resources.pop() {
            if !visited.insert(id.clone())
                || graph.resource_handles.contains_key(&id)
                || observed
                    .resources
                    .get(&id)
                    .is_none_or(|state| state.failure.is_some())
            {
                continue;
            }
            if graph.tasks.resources.contains(&id) {
                return false;
            }
            let dependencies = graph.snapshot.resource_dependencies.get(&id);
            if graph.resource_constructors.contains_key(&id)
                && dependencies
                    .into_iter()
                    .flat_map(|dependencies| dependencies.keys())
                    .all(|dependency| graph.resource_handles.contains_key(dependency))
            {
                return false;
            }
            resources.extend(
                dependencies
                    .into_iter()
                    .flat_map(|dependencies| dependencies.keys())
                    .cloned(),
            );
        }
        true
    }

    /// Member starts join actionable construction and binding before reserving
    /// activation. A stop may interrupt an in-flight start.
    pub(super) fn ready(&self, graph: &Graph, operations: &Operations) -> bool {
        let components = self.components();
        let selected = components
            .iter()
            .filter_map(|id| graph.ids.get(id).copied())
            .collect::<BTreeSet<_>>();
        match self {
            Self::Start { .. } => {
                Self::start_dependencies_settled(graph, operations, &selected)
                    && !operations.conflicts(&selected, true)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| reservation.components.is_disjoint(&components))
            }
            Self::StartMembers { .. } => {
                Self::start_dependencies_settled(graph, operations, &selected)
                    && !operations.conflicts(&selected, false)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| reservation.components.is_disjoint(&components))
            }
            Self::Stop { .. } | Self::StopMembers { .. } => {
                let observed = graph.observed();
                !operations.conflicts(&selected, false)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| {
                            components.iter().all(|id| {
                                !reservation.components.contains(id)
                                    || reservation.committed
                                        && observed
                                            .components
                                            .get(id)
                                            .is_some_and(|node| !node.started)
                            })
                        })
            }
        }
    }

    pub(super) fn validate(&self, graph: &Graph) -> GraphResult<BTreeSet<usize>> {
        let selected = match self {
            Self::StartMembers { members, .. } | Self::StopMembers { members, .. } => {
                member_indices(graph, members)?
            }
            Self::Start {
                component,
                generation,
                ..
            }
            | Self::Stop {
                component,
                generation,
                ..
            } => {
                let index = graph
                    .ids
                    .get(component)
                    .filter(|index| graph.components[**index].generation == *generation)
                    .copied()
                    .ok_or(GraphError::StaleGeneration)?;
                // After a failed creation neither a start nor a stop request
                // is valid (`spec/component_state.qnt`): the request there
                // is a retry.
                let state = graph.observed().components[component].state();
                if state == crate::graph::LifecycleState::CreationFailed {
                    return Err(GraphError::RequestRefused {
                        component: component.clone(),
                        request: if matches!(self, Self::Start { .. }) {
                            "start"
                        } else {
                            "stop"
                        },
                        state,
                    });
                }
                BTreeSet::from([index])
            }
        };
        if matches!(self, Self::Start { .. } | Self::StartMembers { .. })
            && graph.retirement_active()
        {
            return Err(GraphError::OperationInProgress);
        }
        Ok(selected)
    }

    pub(super) fn reject(self, error: GraphError) {
        match self {
            Self::Start { reply, .. } | Self::StartMembers { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Stop { reply, .. } | Self::StopMembers { reply, .. } => {
                let _ = reply.send(Err(error));
            }
        }
    }

    pub(super) async fn begin(
        self,
        graph: &mut Graph,
        operations: &mut Operations,
        _controls: &PipeGuard,
        _cancel: &mut watch::Receiver<bool>,
    ) -> GraphResult<()> {
        let selected = match self.validate(graph) {
            Ok(selected) => selected,
            Err(error) => {
                self.reject(error);
                return Ok(());
            }
        };
        // A request starts the count of the graph's own retries again.
        super::observations::reset_retries(graph, &selected);
        match self {
            Self::Start {
                component, reply, ..
            } => {
                graph.deferred_activation.remove(&component);
                operations.begin_start(graph, selected, Some(reply), true);
                Ok(())
            }
            Self::StartMembers { members, reply } => {
                for id in members.keys() {
                    graph.deferred_activation.remove(id);
                }
                operations.begin_start(graph, selected, Some(reply), true);
                Ok(())
            }
            Self::Stop {
                component, reply, ..
            } => {
                graph.deferred_activation.insert(component);
                operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                Ok(())
            }
            Self::StopMembers { members, reply } => {
                graph.deferred_activation.extend(members.into_keys());
                operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                Ok(())
            }
        }
    }
}

pub(super) struct PendingHandleRequest {
    pub(super) request: HandleRequest,
    pub(super) context: crate::observability::ExecutionContext,
}

impl std::ops::Deref for PendingHandleRequest {
    type Target = HandleRequest;
    fn deref(&self) -> &Self::Target {
        &self.request
    }
}

/// Accepts a single-component start or stop. A request that conflicts only
/// with the operation in flight, or follows a queued request for the same
/// component, is queued for the controller loop instead of failing. A stop
/// supersedes the same component's queued starts.
pub(super) async fn submit_handle_request(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    request: HandleRequest,
) -> GraphResult<()> {
    if matches!(
        &request,
        HandleRequest::Start { .. } | HandleRequest::StartMembers { .. }
    ) && request.abandoned()
    {
        return Ok(());
    }
    if let Err(error) = request.validate(graph) {
        request.reject(error);
        return Ok(());
    }
    if !matches!(
        &request,
        HandleRequest::Start { .. } | HandleRequest::StartMembers { .. }
    ) {
        for component in request.components() {
            operations.supersede_queued_starts(&component);
        }
    }
    let components = request.components();
    let follows_queued = operations
        .handle_requests
        .iter()
        .any(|queued| !queued.components().is_disjoint(&components));
    if follows_queued || !request.ready(graph, operations) {
        if operations.handle_requests.len() >= COMMAND_CAPACITY {
            request.reject(GraphError::OperationInProgress);
        } else {
            operations.handle_requests.push_back(PendingHandleRequest {
                request,
                context: crate::observability::ExecutionContext::current(),
            });
        }
        Ok(())
    } else {
        request.begin(graph, operations, controls, cancel).await
    }
}

/// Begins every queued handle request that no longer conflicts, keeping each
/// component's requests in arrival order. Requests are revalidated when they
/// begin, and those whose caller has gone are dropped. Returns whether any
/// request began.
pub(super) async fn begin_handle_requests(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
) -> GraphResult<bool> {
    let mut began = false;
    let mut blocked = BTreeSet::new();
    let mut position = 0;
    while let Some(request) = operations.handle_requests.get(position) {
        if request.abandoned() {
            operations.handle_requests.remove(position);
        } else if !blocked.is_disjoint(&request.components()) || !request.ready(graph, operations) {
            blocked.extend(request.components());
            position += 1;
        } else if let Some(request) = operations.handle_requests.remove(position) {
            let scope =
                crate::observability::ExecutionScope::capture().with_context(request.context);
            scope
                .scope(request.request.begin(graph, operations, controls, cancel))
                .await?;
            began = true;
        }
    }
    Ok(began)
}
