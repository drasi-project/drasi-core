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

/// What a person asks with a start of one component.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// A start, which says that the component is to run.
    Start,
    /// A retry, which leaves that as it is (`requestRetry`): it ends the failure, and starts
    /// only a component that is to run.
    Retry,
}

/// What a start of a component whose object is damaged waits for: the object that the component
/// gets instead, which is asked for beside the start.
#[derive(Clone)]
pub(crate) struct AnotherObject {
    /// True when the graph does no more for it, also when there is none.
    pub(crate) has_settled: watch::Receiver<bool>,
}

impl AnotherObject {
    fn is_to_come(&self, graph: &Graph, component: &ComponentId) -> bool {
        is_damaged(graph, component) && !*self.has_settled.borrow()
    }

    /// What the start has come to when there is none to begin with.
    fn without_it(graph: &Graph, component: &ComponentId) -> Option<StartOutcome> {
        if !graph.instance_runs {
            return Some(StartOutcome::InstanceNotRunning);
        }
        is_damaged(graph, component).then(|| StartOutcome::Blocked {
            dependencies: Vec::new(),
        })
    }
}

fn is_damaged(graph: &Graph, component: &ComponentId) -> bool {
    let observed = graph.observed();
    let node = observed.components.get(component);
    node.is_some_and(ObservedComponent::is_damaged)
}

/// Lifecycle requests waiting behind conflicting work. Each names its components, whatever
/// objects they have when it begins; a removed component has none.
/// Requests for the same component begin in arrival order.
pub(super) enum HandleRequest {
    Start {
        component: ComponentId,
        generation: ComponentGeneration,
        asked: Asked,
        another: Option<AnotherObject>,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    StartMembers {
        members: BTreeMap<ComponentId, ComponentGeneration>,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    },
    Stop {
        component: ComponentId,
        generation: ComponentGeneration,
        /// It has taken back a start that waited.
        took_back: bool,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    },
    /// The stop of the instance.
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

    /// The component got a new object while the request waited: the request is for that one.
    pub(super) fn is_of_the_new_object(&mut self, id: &ComponentId, new: ComponentGeneration) {
        match self {
            Self::Start {
                component,
                generation,
                ..
            }
            | Self::Stop {
                component,
                generation,
                ..
            } if component == id => *generation = new,
            Self::StartMembers { members, .. } | Self::StopMembers { members, .. } => {
                if let Some(generation) = members.get_mut(id) {
                    *generation = new;
                }
            }
            Self::Start { .. } | Self::Stop { .. } => {}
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
                .snapshot
                .edges
                .iter()
                .map(|edge| &edge.definition)
                .chain(
                    graph
                        .snapshot
                        .unbound_relationships
                        .iter()
                        .filter(|edge| !edge.policy.orphan_permitted)
                        .map(|edge| &edge.definition),
                );
            for edge in edges {
                let binding = &observed.relationships[edge];
                if (&edge.from.component != id && &edge.to.component != id)
                    || !matches!(
                        binding.binding,
                        BindingState::Declared | BindingState::Binding
                    )
                    || binding.failure.is_some()
                    // It is made after a switch, which waits for no start.
                    || graph.data_flow.waits_for_the_switch_of(edge).is_some()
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
                // A start reservation must not obstruct an actionable binding.
                if binding.binding == BindingState::Binding
                    || endpoints.iter().all(|endpoint| {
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
            Self::Start { component, .. } => {
                // One whose clean-up has failed for good does not leave: the start is refused.
                let leaves = operations.leaving.contains(component)
                    && !super::reconcile::is_stalled(graph, component);
                Self::start_dependencies_settled(graph, operations, &selected)
                    && !self.waits_for_another_object(graph)
                    && !leaves
                    && !operations.conflicts(&selected, true)
                    && !operations.is_losing_a_sender(graph, &selected)
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| reservation.components.is_disjoint(&components))
            }
            Self::StartMembers { .. } => {
                Self::start_dependencies_settled(graph, operations, &selected)
                    && !operations.conflicts(&selected, false)
                    && !selected.iter().any(|index| operations.holds_starts(*index))
                    && operations
                        .reconciliation
                        .as_ref()
                        .is_none_or(|reservation| reservation.components.is_disjoint(&components))
            }
            Self::Stop { .. } | Self::StopMembers { .. } => {
                let observed = graph.observed();
                // An object at rest that gets its settings has no work to stop.
                let gets_settings = selected.iter().any(|index| {
                    let active = operations.active.get(index);
                    active.is_some_and(|active| active.operation == Operation::Reconfigure)
                });
                !gets_settings
                    && !operations.conflicts(&selected, false)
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

    /// The components of a request that is valid now. `waiting` are the requests from before it
    /// that wait still.
    pub(super) fn validate(
        &self,
        graph: &Graph,
        waiting: &VecDeque<PendingHandleRequest>,
    ) -> GraphResult<BTreeSet<usize>> {
        let selected = match self {
            Self::StartMembers { members, .. } => member_indices(graph, members)?,
            // One that has left the graph meanwhile has nothing to stop.
            Self::StopMembers { members, .. } => {
                let there = members.iter();
                let there = there.filter(|(id, _)| graph.ids.contains_key(*id));
                member_indices(graph, there)?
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
                    .filter(|index| graph.components[**index].is_named_by(*generation))
                    .copied()
                    .ok_or(GraphError::StaleGeneration)?;
                // After a failed creation neither a start nor a stop request
                // is valid (`spec/component_state.qnt`): the request there
                // is a retry. So it is for a start after a `stop` or a
                // `dispose` that failed, and nothing starts what is disposed.
                let observed = &graph.observed().components[component];
                let state = observed.state();
                // A stop there only withdraws the start, so it is valid while the
                // component is to run.
                let stops_nothing = matches!(self, Self::Stop { .. })
                    && matches!(
                        state,
                        crate::graph::LifecycleState::Pending
                            | crate::graph::LifecycleState::Creating
                            | crate::graph::LifecycleState::Blocked
                    )
                    && !is_to_run(graph, component)
                    && !waiting.iter().any(|queued| queued.starts(component));
                if state == crate::graph::LifecycleState::CreationFailed
                    || stops_nothing
                    || matches!(self, Self::Start { .. })
                        && (state == crate::graph::LifecycleState::Disposing
                            || observed.clean_up_failed())
                {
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
        Ok(selected)
    }

    /// Whether the start waits for the object after the damaged one.
    pub(super) fn waits_for_another_object(&self, graph: &Graph) -> bool {
        matches!(self, Self::Start { component, another: Some(it), .. } if it.is_to_come(graph, component))
    }

    /// Whether the request starts this component.
    pub(super) fn starts(&self, id: &ComponentId) -> bool {
        match self {
            Self::Start { component, .. } => component == id,
            Self::StartMembers { members, .. } => members.contains_key(id),
            Self::Stop { .. } | Self::StopMembers { .. } => false,
        }
    }

    /// The request is not valid any more. A stop has done what it asks for when the start that
    /// it took back was all that it had to stop.
    fn refuse(self, graph: &Graph, error: GraphError) {
        match (self, error) {
            (
                Self::Stop {
                    component,
                    took_back: true,
                    reply,
                    ..
                },
                GraphError::RequestRefused { .. },
            ) if !is_to_run(graph, &component) => {
                let _ = reply.send(Ok(StopReport {
                    revision: graph.snapshot.revision,
                    summary: OperationSummary::Completed,
                    components: BTreeMap::from([(component, StopOutcome::AlreadyStopped)]),
                }));
            }
            (request, error) => request.reject(error),
        }
    }

    fn answers_the_start(self, report: StartReport) {
        if let Self::Start { reply, .. } = self {
            let _ = reply.send(Ok(report));
        }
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
        _cancel: &mut watch::Receiver<bool>,
    ) -> GraphResult<()> {
        // Those that wait still came after it.
        let selected = match self.validate(graph, &VecDeque::new()) {
            Ok(selected) => selected,
            Err(error) => {
                self.refuse(graph, error);
                return Ok(());
            }
        };
        if let Self::Start {
            component,
            another: Some(_),
            ..
        } = &self
        {
            if let Some(outcome) = AnotherObject::without_it(graph, component) {
                set_to_run(graph, [component], true);
                let report = report_of(graph, component.clone(), outcome);
                self.answers_the_start(report);
                return Ok(());
            }
        }
        // A request for a component starts the count of the graph's own retries again. One
        // for the instance does so only for what it starts.
        let selected = match &self {
            Self::StartMembers { .. } => without_the_failed(graph, selected),
            _ => selected,
        };
        if !matches!(self, Self::StopMembers { .. }) {
            super::observations::reset_retries(graph, &selected);
        }
        match self {
            Self::Start {
                component,
                asked,
                reply,
                ..
            } => {
                if asked == Asked::Start {
                    set_to_run(graph, [&component], true);
                }
                operations.ends_the_failures(graph, &selected);
                if !graph.instance_runs {
                    let outcome = StartOutcome::InstanceNotRunning;
                    let _ = reply.send(Ok(report_of(graph, component, outcome)));
                    return Ok(());
                }
                operations.begin_start_of_a_person(graph, selected, asked, reply);
                Ok(())
            }
            Self::StartMembers { reply, .. } => {
                operations.begin_start(graph, selected, Some(reply), StartedBy::Person);
                Ok(())
            }
            Self::Stop {
                component, reply, ..
            } => {
                set_to_run(graph, [&component], false);
                operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                Ok(())
            }
            // A shutdown leaves no failure.
            Self::StopMembers { reply, .. } if operations.terminal_stop => {
                operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                Ok(())
            }
            Self::StopMembers { reply, .. } => {
                operations.begin_stop_of_the_instance(graph, selected, reply);
                Ok(())
            }
        }
    }
}

/// What becomes of a start that a stop takes back. A stop of the instance leaves what is to run.
pub(super) fn taken_back(graph: &Graph) -> StartOutcome {
    if graph.instance_runs {
        StartOutcome::NotRequested
    } else {
        StartOutcome::InstanceNotRunning
    }
}

/// The report of a start of one component that calls no hook.
pub(super) fn report_of(
    graph: &Graph,
    component: ComponentId,
    outcome: StartOutcome,
) -> StartReport {
    StartReport {
        revision: graph.snapshot.revision,
        summary: OperationSummary::Completed,
        components: BTreeMap::from([(component, outcome)]),
    }
}

/// Without the components that failed since the start of the instance looked at them: it ends no
/// failure (`start` in `spec/drasilib_unit.qnt`).
fn without_the_failed(graph: &Graph, selected: BTreeSet<usize>) -> BTreeSet<usize> {
    let observed = graph.observed();
    let has_failed = |index: &usize| {
        let node = &observed.components[graph.nodes[*index].descriptor.id()];
        node.failure.is_some()
            && matches!(
                node.lifecycle,
                ComponentLifecycle::Failed | ComponentLifecycle::Stopping
            )
    };
    let selected = selected.into_iter();
    selected.filter(|index| !has_failed(index)).collect()
}

impl Operations {
    /// A start or a retry ends the failure of a component that has stopped already
    /// (`requestStart`, `requestRetry`). The start is due from the same publication on, so
    /// nobody sees the graph at rest between the two (P12).
    fn ends_the_failures(&mut self, graph: &mut Graph, selected: &BTreeSet<usize>) {
        for index in selected {
            let id = graph.nodes[*index].descriptor.id().clone();
            let observed = graph.observed();
            let node = &observed.components[&id];
            let has_stopped = node.realization == RealizationState::Created
                && matches!(
                    node.lifecycle,
                    ComponentLifecycle::Failed | ComponentLifecycle::Stopped
                )
                && !self.active.contains_key(index)
                && graph.components[*index]
                    .take()
                    .is_ok_and(|lease| !lease.attempted);
            if node.failure.is_none() || !has_stopped {
                continue;
            }
            if starts_by_itself(graph, &id) {
                graph.due_starts.insert(id.clone());
            }
            super::stop::acknowledge_stop(graph, &id);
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
/// supersedes the same component's queued starts, which came before it: a start that comes
/// while the stop waits is the later request, and stays (P9).
pub(super) async fn submit_handle_request(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    mut request: HandleRequest,
) -> GraphResult<()> {
    if matches!(
        &request,
        HandleRequest::Start { .. } | HandleRequest::StartMembers { .. }
    ) && request.abandoned()
    {
        return Ok(());
    }
    if let Err(error) = request.validate(graph, &operations.handle_requests) {
        request.reject(error);
        return Ok(());
    }
    if !matches!(
        &request,
        HandleRequest::Start { .. } | HandleRequest::StartMembers { .. }
    ) {
        for component in request.components() {
            let some = operations.supersede_queued_starts(graph, &component);
            if let HandleRequest::Stop { took_back, .. } = &mut request {
                *took_back = some;
            }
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
        request.begin(graph, operations, cancel).await
    }
}

/// Begins every queued handle request that no longer conflicts, keeping each
/// component's requests in arrival order. Requests are revalidated when they
/// begin, and those whose caller has gone are dropped. Returns whether any
/// request began.
pub(super) async fn begin_handle_requests(
    graph: &mut Graph,
    operations: &mut Operations,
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
                .scope(request.request.begin(graph, operations, cancel))
                .await?;
            began = true;
        }
    }
    Ok(began)
}
