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

//! The controller's event loop and its command dispatch.

use super::*;

pub(in crate::graph::engine) async fn run(
    graph: &mut Graph,
    cancel: &mut watch::Receiver<bool>,
    mut commands: CommandReceiver,
    auto_start: bool,
) -> GraphResult<()> {
    if *cancel.borrow() {
        return Err(GraphError::Cancelled);
    }
    let mut operations = Operations::default();
    let mut controls = deploy(graph, cancel, &mut operations).await?;
    for index in graph.order.clone() {
        operations.attach_control(graph, index)?;
    }
    operations.refresh_connections(graph)?;
    let mut peer_changes = graph.peers.subscribe();
    let metadata_changes = graph.metadata_changes.clone();
    if auto_start {
        operations.begin_start(graph, select(graph, &GraphSelection::All)?, None, false);
    } else {
        graph.state.send_replace(GraphState::Ready);
    }
    'controller: loop {
        tokio::task::consume_budget().await;
        if *cancel.borrow() {
            return Err(GraphError::Cancelled);
        }
        if let Some(command) = graph.pending_exclusive_commands.pop_front() {
            handle_command(
                graph,
                &mut operations,
                &mut controls,
                cancel,
                command,
                &mut commands,
            )
            .await?;
            continue;
        }
        if operations.resources_dirty
            || operations.resource_revision != Some(graph.snapshot.revision)
        {
            operations.resources_dirty = false;
            operations.resource_revision = Some(graph.snapshot.revision);
            super::super::resource_tasks::advance_construction(graph)?;
        }
        operations.advance_additions(graph)?;
        bind_dirty_dependencies(graph, &mut operations, &mut controls, cancel, &mut commands)
            .await?;
        if !graph.pending_exclusive_commands.is_empty() {
            continue;
        }
        // Finished groups free the controller for queued requests, and a
        // request that begins may finish at once, so repeat until none begins.
        loop {
            operations.advance_drains(graph, &controls)?;
            let released_start = operations.advance_start(graph)?;
            operations.advance_stop(graph)?;
            if released_start {
                // The completed group may have blocked deferred connection binding.
                continue 'controller;
            }
            if !begin_handle_requests(graph, &mut operations, &controls, cancel).await? {
                break;
            }
        }
        if auto_start
            && operations.active.is_empty()
            && operations.starting.is_empty()
            && operations.stopping.is_empty()
            && operations.draining.is_empty()
            && operations.retirements.is_empty()
            && graph.tasks.resources.is_empty()
            && operations.pending_creation.is_empty()
            && operations.pending_auto_start.is_empty()
            && operations.propagated_stop.is_empty()
        {
            let observed = graph.observed();
            let failed = observed
                .components
                .values()
                .any(|node| node.failure.is_some())
                || observed
                    .relationships
                    .values()
                    .any(|edge| edge.failure.is_some())
                || observed
                    .resources
                    .values()
                    .any(|resource| resource.failure.is_some())
                || observed.startup.as_ref().is_some_and(|report| {
                    report.summary == OperationSummary::CompletedWithFailures
                });
            if !failed {
                return Ok(());
            }
        }
        let deadline = operations.next_drain_deadline();
        tokio::select! {
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            _ = metadata_changes.notified() => super::super::reaction_delivery::publish(graph),
            job = graph.tasks.resources.next(), if !graph.tasks.resources.is_empty() => {
                if let Err(error) = super::super::resource_tasks::complete(graph, &job) {
                    log::debug!("Resource callback completed with a retained failure: {error}");
                }
                operations.dependencies_changed();
            }
            _ = drain_deadline(deadline) => {},
            completion = operations.drain_futures.next(), if !operations.drain_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_drain(graph, completion); }
            }
            completion = operations.control_futures.next(), if !operations.control_futures.is_empty() && !graph.retirement_active() => {
                if let Some(completion) = completion {
                    operations.complete_control(graph, completion);
                }
            }
            changed = peer_changes.changed() => {
                changed.map_err(|_| GraphError::ControllerClosed)?;
            }
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion {
                    operations.complete(graph, completion, &controls)?;
                }
            }
            result = operations.retirements.next(), if !operations.retirements.is_empty() => {
                if let Some(result) = result {
                    let _ = operations.complete_retirement(graph, result);
                }
                if operations.retirements.is_empty() { operations.retiring.clear(); }
            }
            command = commands.recv() => {
                let command = command.ok_or(GraphError::ControllerClosed)?;
                handle_command(graph, &mut operations, &mut controls, cancel, command, &mut commands).await?;
            }
        }
    }
}

// INVARIANT: component; validated component; outgoing relationship; a received command is
// present
#[allow(clippy::expect_used, clippy::unreachable)]
pub(super) fn handle_command<'a>(
    graph: &'a mut Graph,
    operations: &'a mut Operations,
    controls: &'a mut PipeGuard,
    cancel: &'a mut watch::Receiver<bool>,
    command: Command,
    commands: &'a mut CommandReceiver,
) -> BoxFuture<'a, GraphResult<()>> {
    let scope =
        crate::observability::ExecutionScope::capture().with_context(commands.context.clone());
    scope.scope(async move {
        if operations.reconciliation.as_ref().is_some_and(|reservation| !reservation.committed) {
            let key = match &command {
                Command::ObserveResources { component, generation, .. } =>
                    Some((component.clone(), *generation, false)),
                Command::ObservePlugin { component, generation, .. } =>
                    Some((component.clone(), *generation, true)),
                _ => None,
            };
            if let Some((component, generation, plugin)) = key {
                if graph.observed().components.get(&component).is_some_and(|node| node.generation == generation) {
                    if let Some(previous) = graph.pending_metadata.insert((component, plugin), command) {
                        retire_metadata(graph, operations, previous)?;
                    }
                } else {
                    retire_metadata(graph, operations, command)?;
                }
                return Ok(());
            }
        }
        if operations
            .reconciliation
            .as_ref()
            .is_some_and(|reservation| !reservation.permits(graph, &command))
        {
            // Management's own requests wait for the reconciliation, such as
            // an internal binding pass, instead of failing against it.
            if matches!(
                command,
                Command::ReconcileComponents { .. }
                    | Command::StopForShutdown { .. }
                    | Command::CompletedUpdates { .. }
                    | Command::HeldUpdates { .. }
                    | Command::ReadStartingStates { .. }
                    | Command::ConfirmUpdates { .. }
            ) && graph.pending_exclusive_commands.len() < COMMAND_CAPACITY
            {
                graph.pending_exclusive_commands.push_back(command);
            } else if let Command::StartMembers { members, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::StartMembers { members, reply }).await?;
            } else if let Command::HandleStart { component, generation, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::Start { component, generation, reply }).await?;
            } else if let Command::StopMembers { members, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::StopMembers { members, reply }).await?;
            } else if let Command::HandleStop { component, generation, reply } = command {
                submit_handle_request(graph, operations, controls, cancel, HandleRequest::Stop { component, generation, reply }).await?;
            } else if let Command::Add { addition, reply, .. } = command {
                let rejected = super::super::addition::RejectedAddition::new(addition);
                graph.rejected_additions.lock_recover()
                    .push(rejected.clone());
                let _ = reply.send(Err(GraphError::AdditionRejected {
                    cause: Box::new(GraphError::OperationInProgress),
                    addition: rejected,
                }));
            } else {
                if let Some(resources) = command.rejected_resources() {
                    graph.rejected_resources.push(resources);
                }
                retire_callback(graph, operations, None, move |_| {
                    command.reject(GraphError::OperationInProgress); Ok(())
                })?;
            }
            return Ok(());
        }
        match Some(command) {
                #[cfg(test)]
                Some(Command::SourceSchemaCaptureTestGate { component, entered, release, reply }) => {
                    operations.source_schema_capture_test_gate = Some((component, entered, release));
                    let _ = reply.send(Ok(()));
                }
                Some(Command::RetiredResources(reply)) => {
                    let resources = graph.retirement.as_ref().filter(|state| state.retired())
                        .map(|state| state.resources.keys().filter(|id| graph.resource_retired(id)).cloned().collect()).unwrap_or_default();
                    let _ = reply.send(resources);
                }
                Some(Command::FreezeRecovery { resources, components, allow_processing_failure, reply }) => {
                    let result = if graph.retirement_active()
                        || !operations.active.is_empty()
                        || !operations.futures.is_empty()
                        || !operations.starting.is_empty()
                        || !operations.stopping.is_empty()
                        || !operations.draining.is_empty()
                        || !operations.propagated_stop.is_empty()
                        || !operations.pending_auto_start.is_empty()
                        || !graph.tasks.resources.is_empty()
                        || !graph.tasks.preparations.is_empty()
                        || !graph.tasks.pipes.is_empty()
                        || !graph.tasks.retirements.is_empty()
                    {
                        Err(GraphError::OperationInProgress)
                    } else {
                        super::super::RecoveryFreeze::capture(graph, &resources, &components, allow_processing_failure)
                    };
                    let _ = reply.send(result);
                }
                Some(Command::ReadinessPolicy { component, generation, required, management_access, reply }) => {
                    let result = (|| {
                        component_configuration_access(graph, management_access, &component)?;
                        let state = graph.observed();
                        let node = state.components.get(&component)
                            .filter(|node| node.generation == generation)
                            .ok_or(GraphError::StaleGeneration)?;
                        if matches!(node.lifecycle, ComponentLifecycle::Starting | ComponentLifecycle::Running) {
                            return Err(GraphError::OperationInProgress);
                        }
                        if graph.snapshot.readiness_required.contains(&component) != required {
                            let revision = graph.snapshot.revision.0.checked_add(1)
                                .ok_or_else(|| GraphError::internal("graph revision exhausted"))?;
                            if required {
                                graph.snapshot.readiness_required.insert(component.clone());
                            } else {
                                graph.snapshot.readiness_required.remove(&component);
                            }
                            graph.snapshot.revision = GraphRevision(revision);
                            graph.publish_desired();
                            update(graph, |state| state.revision = GraphRevision(revision));
                        }
                        Ok(())
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::Rename { component, generation, name, management_access, reply }) => {
                    let result = component_configuration_access(graph, management_access, &component)
                        .and_then(|()| graph.rename_component(&component, generation, name));
                    if result.is_ok() { operations.dependencies_changed(); }
                    let _ = reply.send(result);
                }
                #[cfg(test)]
                Some(Command::AutoStart) => {
                    for &index in graph.ids.values() {
                        if operations.reconciliation.as_ref().is_some_and(|reservation| {
                            reservation.components.contains(graph.nodes[index].descriptor.id())
                        }) {
                            continue;
                        }
                        if graph.snapshot.lifecycle_policies[graph.nodes[index].descriptor.id()].auto_start {
                            graph.deferred_activation.remove(graph.nodes[index].descriptor.id());
                            operations.pending_auto_start.insert(index, false.into());
                        }
                    }
                }
                Some(Command::BindStream { component, generation, port, stream, management_access, reply }) => {
                    let result = (|| {
                        component_configuration_access(graph, management_access, &component)?;
                        let index = *graph.ids.get(&component).ok_or(GraphError::StaleGeneration)?;
                        let state = graph.observed();
                        if state.components[&component].generation != generation {
                            return Err(GraphError::StaleGeneration);
                        }
                        if !graph.nodes[index].descriptor.ports().iter().any(|candidate| {
                            candidate.id() == &port
                                && candidate.direction() == crate::graph::PortDirection::Output
                                && candidate.kind() == crate::graph::PortKind::Data
                        }) {
                            return Err(topology("stream binding does not name a data output port"));
                        }
                        // An unused output can gain its first stream while its owner
                        // is running. This must not rename an established stream.
                        if let Some(bound) = graph.nodes[index].output_streams.get(&port) {
                            if bound == &stream { return Ok(()); }
                            return Err(topology("use topology reconciliation to change an assigned output stream"));
                        }
                        if graph.snapshot.nodes.iter().any(|node| {
                            node.output_streams.iter().any(|(other, value)| {
                                value == &stream && (node.descriptor.id() != &component || other != &port)
                            })
                        }) {
                            return Err(topology("duplicate output stream identity"));
                        }
                        let revision = GraphRevision(graph.snapshot.revision.0.checked_add(1)
                            .ok_or_else(|| GraphError::internal("graph revision exhausted"))?);
                        graph.nodes[index].output_streams.insert(port.clone(), stream.clone());
                        let mut nodes = graph.snapshot.nodes.to_vec();
                        nodes.iter_mut().find(|node| node.descriptor.id() == &component)
                            .expect("component").output_streams.insert(port, stream);
                        graph.snapshot.nodes = nodes.into();
                        graph.snapshot.revision = revision;
                        graph.publish_desired();
                        update(graph, |state| state.revision = revision);
                        Ok(())
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ObserveResources { component, generation, bindings }) => {
                    let slot = graph.ids.get(&component).map(|index| graph.components[*index].clone())
                        .filter(|slot| slot.generation == generation);
                    let mut retired: Vec<_> = bindings.iter().map(|(_, handle)| handle.clone()).collect();
                    let result = super::super::resources::observe(graph, component.clone(), generation, bindings, &mut retired);
                    retire_callback(graph, operations, slot, move |identity|
                        drop_resource_handles(identity, retired)
                    )?;
                    if let Err(error) = result {
                        if matches!(error, GraphError::StaleGeneration) {
                            log::debug!("Ignoring retired provider observation for {component}");
                        } else {
                            log::error!("Provider observation failed for {component}: {error}");
                            let failure = failure(error, FailurePhase::Control);
                            update(graph, |state| {
                                if let Some(node) = state.components.get_mut(&component) {
                                    node.failure = Some(failure);
                                    node.health = ComponentHealth::Degraded;
                                }
                            });
                        }
                    }
                }
                Some(Command::ObservePlugin { component, generation, plugin }) => {
                    if let Err(error) = super::super::resources::observe_plugin(graph, &component, generation, plugin) {
                        if matches!(error, GraphError::StaleGeneration) {
                            log::debug!("Ignoring plugin observation from retired component {component}");
                        } else {
                            log::error!("Plugin observation failed for {component}: {error}");
                            let failure = failure(error, FailurePhase::Validation);
                            update(graph, |state| {
                                if let Some(node) = state.components.get_mut(&component) {
                                    node.failure = Some(failure);
                                    node.health = ComponentHealth::Degraded;
                                }
                            });
                        }
                    }
                }
                Some(Command::ReconcileComponents { previous, desired, bindings, activation, delete_owned_resources, updates, reply }) => {
                    let active_generations: BTreeMap<_, _> = graph.observed().components.iter()
                        .filter(|(id, node)| activation.contains_key(*id)
                            && matches!(node.lifecycle, ComponentLifecycle::Running | ComponentLifecycle::Starting))
                        .map(|(id, node)| (id.clone(), node.generation)).collect();
                    // The components this reconciliation retries; each is
                    // started again, as it was asked to run.
                    let mut retried = BTreeSet::new();
                    let prepared = async {
                        let affected = previous.components.iter().chain(&desired.components)
                            .filter_map(|node| graph.ids.get(node.descriptor.id()).copied()).collect();
                        reconcile::settle_propagated_stops(graph, operations, controls, cancel, commands, &affected).await?;
                        if graph.retirement.as_ref().is_some_and(|state| state.active() && !state.retired()) {
                            return Err(GraphError::OperationInProgress);
                        }
                        let current = graph.snapshot.select(GraphSelection::All)?;
                        let target = crate::management::compose_definition(current.clone(), &previous, &desired, &graph.observation_resources)
                            .map_err(|error| GraphError::topology_cause("cannot compose the desired definition", error))?;
                        let mut changes = Vec::new();
                        // An accepted update of an unchanged component (a
                        // rebuild that cascades to it, 7.3) is applied too.
                        if !crate::management::equivalent(&current, &target).map_err(|error| GraphError::internal_cause("cannot compare definitions", error))?
                            || updates.keys().any(|id| graph.ids.contains_key(id))
                            || !bindings.resource_constructors.is_empty()
                            || bindings.factories.factories.iter().any(|(id, factory)| {
                                graph.factories.get(id).is_none_or(|current| !Arc::ptr_eq(current, factory))
                            })
                        {
                            changes.push(reconcile::DesiredMutation::SetTopology(target));
                        }
                        for (id, supplied) in &bindings.resources {
                            if graph.resource_handles.get(id).is_some_and(|current| !current.same_shared_instance(supplied)) {
                                if desired.resource_configurations.contains_key(id) {
                                    return Err(topology("reconstructible resources require recipe-based replacement"));
                                }
                                changes.push(reconcile::DesiredMutation::RebindResource(id.clone()));
                            }
                        }
                        for id in bindings.resource_constructors.keys() {
                            if graph.snapshot.resources.contains_key(id) && !desired.resource_configurations.contains_key(id) {
                                changes.push(reconcile::DesiredMutation::RebindResource(id.clone()));
                            }
                        }
                        if graph.retirement.as_ref().is_some_and(|state| state.retired()) {
                            for node in &desired.components {
                                if graph.component_retired(node.descriptor.id()) {
                                    changes.push(reconcile::DesiredMutation::ReplaceComponent(node.clone()));
                                }
                            }
                        }
                        let observed = graph.observed();
                        let requested = graph.retry_requests.lock_recover().clone();
                        let mut retry_counts = BTreeMap::new();
                        for node in &desired.components {
                            // A retry request for a failed creation builds the
                            // component again whatever its failure
                            // (`requestCreateAgain` in `spec/component_state.qnt`);
                            // the graph's own retries are only for a failure
                            // that can pass. An object a program supplied is not
                            // built by the graph, so its failure stays.
                            if let Some(state) = observed.components.get(node.descriptor.id()).filter(|state| {
                                state.retried_by_reconciliation()
                                    || (state.realization == RealizationState::CreationFailed
                                        && state.failure.is_some()
                                        && matches!(node.construction, crate::graph::ComponentConstruction::Factory(_))
                                        && requested.contains(node.descriptor.id()))
                            }) {
                                // The graph tries a component again by itself
                                // only up to its retry limit: then the
                                // component stays failed until a request
                                // (`spec/component_state.qnt`).
                                let count = if requested.contains(node.descriptor.id()) { 0 } else {
                                    if !observed.retries_by_itself(state) { continue; }
                                    state.retries + 1
                                };
                                retry_counts.insert(node.descriptor.id().clone(), count);
                                // A reset that readers keeping nothing durable
                                // held back waits for them: rebuilt, they read
                                // the reset output's new starting state.
                                let readers = graph.ids.get(node.descriptor.id())
                                    .and_then(|index| graph.components[*index].take().ok())
                                    .map(|lease| lease.bootstrap.take_reader_rebuilds())
                                    .unwrap_or_default();
                                for reader in desired.components.iter().filter(|reader| readers.contains(reader.descriptor.id())) {
                                    changes.push(reconcile::DesiredMutation::ReplaceComponent(reader.clone()));
                                }
                                retried.insert(node.descriptor.id().clone());
                                changes.push(reconcile::DesiredMutation::Retry(GraphSelection::Exact(vec![node.descriptor.id().clone()])));
                            }
                        }
                        // A request for a component that this pass does not
                        // retry (a started component whose failure cannot
                        // pass, or one with no failure) is dropped.
                        graph.retry_requests.lock_recover().retain(|id| retry_counts.contains_key(id));
                        if changes.is_empty() { Ok(None) }
                        else {
                            let mut preview = reconcile::preview_with_updates(graph, changes, updates)?;
                            if !delete_owned_resources.is_subset(preview.removed()) {
                                return Err(topology("state removal requires an explicitly removed member"));
                            }
                            preview.delete_owned_resources = delete_owned_resources;
                            preview.retried.extend(retry_counts);
                            Ok(Some(preview))
                        }
                    }.await;
                    let result = match prepared {
                        Ok(Some(preview)) => reconcile::execute(graph, operations, controls, cancel, preview, bindings, commands).await,
                        Ok(None) => Ok(reconcile::ReconciliationReport {
                            revision: graph.snapshot.revision,
                            summary: OperationSummary::Completed,
                            committed: true,
                            creation: BTreeMap::new(),
                            startup: None,
                            removed: BTreeSet::new(),
                            failures: Vec::new(),
                        }),
                        Err(error) => Err(error),
                    };
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        graph.complete_retirement();
                        for (id, guard) in activation {
                            if !guard.is_cancelled() && graph.observed().components.get(&id).is_some_and(|node| {
                                node.failure.is_none()
                                    && !matches!(node.lifecycle, ComponentLifecycle::Running | ComponentLifecycle::Starting)
                                    && !(node.lifecycle_requested && node.lifecycle == ComponentLifecycle::Stopped
                                        && active_generations.get(&id) != Some(&node.generation)
                                        && !retried.contains(&id))
                            }) {
                                if let Some(index) = graph.ids.get(&id) {
                                    graph.deferred_activation.remove(&id);
                                    operations.pending_auto_start.insert(*index, PendingActivation {
                                        force: true, cancellation: Some(guard),
                                    });
                                }
                            }
                        }
                    }
                    // Bind the edges of the members this reconciliation
                    // created before reporting, so its caller never sees them
                    // still binding.
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        if let Err(error) = bind_dirty_dependencies(graph, operations, controls, cancel, commands).await {
                            let _ = reply.send(result);
                            return Err(error);
                        }
                    }
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    let _ = reply.send(result);
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::CompletedUpdates { expected, reply }) => {
                    let result = (|| {
                        let mut completed = Vec::new();
                        for expected in expected {
                            let Some(&index) = graph.ids.get(&expected.component_id) else {
                                completed.push(expected);
                                continue;
                            };
                            let lease = match graph.components[index].take() {
                                Ok(lease) => lease,
                                Err(GraphError::OperationInProgress) => continue,
                                Err(error) => return Err(error),
                            };
                            // An update of a component that is not built has
                            // nothing to apply to: it is built from the new
                            // configuration when it is next started. So is a
                            // component whose object did not take its update:
                            // that object is not started again.
                            let built = lease.component.is_constructed()
                                && !lease.disposed
                                && graph.observed().components[&expected.component_id].realization
                                    != RealizationState::CreationFailed
                                && !graph.observed().components[&expected.component_id].update_failed();
                            // A creation that waits only for its producers to
                            // be built (7.7) is under way, not abandoned.
                            let building = operations.pending_creation.contains_key(&index)
                                && graph.observed().components[&expected.component_id]
                                    .build_queued();
                            if !built
                                && !building
                                && !operations.active.contains_key(&index)
                                && lease.pending_update.as_ref().is_none_or(|update|
                                    update.operation_id.as_ref() == expected.operation_id)
                            {
                                completed.push(expected);
                                continue;
                            }
                            // A state rebuild of a stopped component waits for
                            // a producer that does not run, and a recreation of
                            // a built component waits for the dependencies that
                            // block it: the component keeps the update and
                            // applies it when it next starts.
                            if deferred_update(graph, &expected.component_id, &lease)
                                && !operations.active.contains_key(&index)
                                && lease.pending_update.as_ref().is_some_and(|update|
                                    update.operation_id.as_ref() == expected.operation_id)
                            {
                                completed.push(expected);
                                continue;
                            }
                            // So does an in-place update accepted while its
                            // component is stopped; one restored after a
                            // restart stays pending until it is applied.
                            if held_update(graph, &expected.component_id, &lease)
                                && !operations.active.contains_key(&index)
                                && lease.pending_update.as_ref().is_some_and(|update|
                                    update.operation_id.as_ref() == expected.operation_id
                                        && !update.require_confirmation)
                            {
                                completed.push(expected);
                                continue;
                            }
                            if lease.applied_update.as_deref() == Some(expected.operation_id.as_str())
                                && !operations.active.contains_key(&index)
                                && graph.observed().components[&expected.component_id].failure.is_none()
                                && !operations.stopping.iter().any(|group| group.selected.contains(&index))
                                && (!graph.deferred_activation.contains(&expected.component_id)
                                    || lease.pending_update.as_ref().is_none_or(|update|
                                        update.plan.data == crate::graph::ComponentUpdateData::Preserve)
                                    || graph.observed().components[&expected.component_id].lifecycle == ComponentLifecycle::Stopped)
                                && lease.pending_update.as_ref().is_some_and(|update|
                                    update.operation_id.as_ref() == expected.operation_id && update.require_confirmation)
                            {
                                completed.push(expected);
                            }
                        }
                        Ok(completed)
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::HeldUpdates { components, reply }) => {
                    let result = (|| {
                        let mut held = BTreeMap::new();
                        for id in components {
                            let Some(&index) = graph.ids.get(&id) else { continue };
                            let lease = match graph.components[index].take() {
                                Ok(lease) => lease,
                                Err(GraphError::OperationInProgress) => continue,
                                Err(error) => return Err(error),
                            };
                            if held_update(graph, &id, &lease) && !operations.active.contains_key(&index) {
                                if let Some(update) = &lease.pending_update {
                                    held.insert(id, update.current.clone());
                                }
                            }
                        }
                        Ok(held)
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ReadStartingStates { components, reply }) => {
                    let result = (|| {
                        let mut read = BTreeMap::new();
                        for id in components {
                            let Some(&index) = graph.ids.get(&id) else { continue };
                            // A component at work is not idle; its object
                            // has started, which the planner sees already.
                            let lease = match graph.components[index].take() {
                                Ok(lease) => lease,
                                Err(GraphError::OperationInProgress) => continue,
                                Err(error) => return Err(error),
                            };
                            let producers = lease.bootstrap.read_producers();
                            if !producers.is_empty() {
                                read.insert(id, producers);
                            }
                        }
                        Ok(read)
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ConfirmUpdates { completed, reply }) => {
                    let result = (|| {
                        let mut resume = BTreeSet::new();
                        for completed in completed {
                            let Some(&index) = graph.ids.get(&completed.component_id) else { continue };
                            let mut lease = graph.components[index].take()?;
                            let deferred = held_update(graph, &completed.component_id, &lease);
                            if let Some(update) = lease.pending_update.as_mut().filter(|update|
                                deferred && update.operation_id.as_ref() == completed.operation_id)
                            {
                                update.require_confirmation = false;
                                continue;
                            }
                            if let Some(update) = &lease.pending_update {
                                let built = lease.component.is_constructed()
                                    && !lease.disposed
                                    && graph.observed().components[&completed.component_id].realization
                                        != RealizationState::CreationFailed
                                    && !graph.observed().components[&completed.component_id].update_failed();
                                if update.operation_id.as_ref() != completed.operation_id
                                    || built
                                        && lease.applied_update.as_deref() != Some(completed.operation_id.as_str())
                                {
                                    return Err(topology("update completion does not match the retained execution"));
                                }
                                lease.pending_update = None;
                                if lease.attempted && lease.processing_paused {
                                    resume.insert(completed.component_id);
                                }
                            }
                        }
                        reconcile::resume(graph, operations, &resume)?;
                        operations.dependencies_changed();
                        Ok(())
                    })();
                    let _ = reply.send(result);
                }
                Some(Command::ProtectComponents { components, resources, reply }) => {
                    graph.protected_components = components;
                    graph.protected_resources = resources;
                    let _ = reply.send(Ok(()));
                }
                Some(Command::Add { addition, created, management_access, reply }) => {
                    accept_addition(graph, operations, addition, created, management_access, reply);
                }
                Some(Command::RegisterFactory { factory, reply }) => {
                    let identity = factory.descriptor().implementation.clone();
                    let result = if let Some(current) = graph.factories.get(&identity) {
                        if Arc::ptr_eq(current, &factory) {
                            Ok(())
                        } else {
                            Err(topology("an implementation identity cannot be rebound to a different factory"))
                        }
                    } else {
                        graph.factories.insert(identity, factory);
                        operations.dependencies_changed();
                        Ok(())
                    };
                    let _ = reply.send(result);
                }
                Some(Command::Subscriptions { mut connections, subscriber, management_access, reply }) => {
                    let generation_valid = subscriber.as_ref().is_none_or(|(subscriber, generation)| {
                        graph.ids.get(subscriber).is_some_and(|index| graph.components[*index].generation == *generation)
                    });
                    if let Some((subscriber, _)) = subscriber {
                        connections.extend(graph.snapshot.subscriptions.iter().filter(|(_, to)| to != &subscriber).cloned());
                    }
                    let protected = |connections: &[(ComponentId, ComponentId)]| {
                        connections.iter().filter(|(from, to)| {
                            graph.protected_components.contains(from) || graph.protected_components.contains(to)
                        }).cloned().collect::<BTreeSet<_>>()
                    };
                    let old = graph.snapshot.subscriptions.as_ref();
                    let permission = configuration_access(graph, management_access).and_then(|_| {
                        if !generation_valid { return Err(GraphError::StaleGeneration); }
                        if !management_access && protected(old) != protected(&connections) {
                            Err(topology("connection configuration is managed by DrasiLib"))
                        } else { Ok(()) }
                    }).and_then(|_| {
                        for (from, _) in &connections {
                            if let Some(index) = graph.ids.get(from) {
                                if graph.components[*index].recovery_contract()?.source_admission.is_some() {
                                    return Err(topology("source admission cannot publish through an untracked subscription"));
                                }
                            }
                        }
                        if !graph.snapshot.recovery_requirements.is_empty() {
                            let old: BTreeSet<_> = old.iter().cloned().collect();
                            let new: BTreeSet<_> = connections.iter().cloned().collect();
                            let changed: Vec<_> = old.symmetric_difference(&new).collect();
                            if !changed.is_empty() {
                                let mut candidate = graph.snapshot.clone();
                                candidate.subscriptions = connections.clone().into();
                                for requirement in &candidate.recovery_requirements {
                                    let report = graph.recovery_report_in(&candidate, requirement)?;
                                    if changed.iter().any(|(_, to)| report.participants.contains(to)) {
                                        report.validate()?;
                                    }
                                }
                            }
                        }
                        Ok(())
                    });
                    let result = if let Err(error) = permission {
                        Err(error)
                    } else if connections.iter().any(|(from, to)| from == to || !graph.ids.contains_key(to)) {
                        Err(topology("a subscription requires distinct components and an existing subscriber"))
                    } else {
                        match graph.snapshot.revision.0.checked_add(1) {
                            Some(revision) => {
                                let mut candidate = graph.snapshot.clone();
                                candidate.subscriptions = connections.into();
                                let validated = super::super::dependency_order(
                                    &graph.ids, &candidate.edges, &candidate.subscriptions,
                                );
                                validated.and_then(|order| {
                                    operations.refresh_connections_for(graph, &candidate)?;
                                    candidate.revision = GraphRevision(revision);
                                    graph.snapshot = candidate;
                                    graph.order = order;
                                    graph.publish_desired();
                                    update(graph, |state| state.revision = GraphRevision(revision));
                                    Ok(())
                                })
                            }
                            None => Err(GraphError::internal("graph revision exhausted")),
                        }
                    };
                    let _ = reply.send(result);
                }
                Some(Command::ControlHandler { component, generation, handler, management_access, reply }) => {
                    let result = component_configuration_access(graph, management_access, &component).and_then(|_| graph.ids.get(&component)
                        .filter(|index| graph.components[**index].generation == generation)
                        .and_then(|index| operations.control_handlers.get(index))
                        .ok_or(GraphError::StaleGeneration)
                        .map(|handlers| { handlers.send_replace(Some(handler)); }));
                    let _ = reply.send(result);
                }
                Some(Command::HandleStart { component, generation, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::Start { component, generation, reply }).await?;
                }
                Some(Command::StartMembers { members, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::StartMembers { members, reply }).await?;
                }
                Some(Command::PrepareStateRebuild { component, reply }) => {
                    let result = (|| {
                        let index = *graph.ids.get(&component).ok_or(GraphError::StaleGeneration)?;
                        let selected = crate::graph::runtime::graph_query::query_members(
                            &graph.registry.borrow(), &component)
                            .keys().map(|id| graph.ids[id]).collect::<BTreeSet<_>>();
                        let lease = match graph.components[index].take() {
                            Ok(lease) => lease,
                            Err(GraphError::OperationInProgress) if operations.active.get(&index)
                                .is_some_and(|active| active.operation == Operation::Start) => {
                                return Ok(Some((selected, graph.deferred_activation.contains(&component))));
                            }
                            Err(error) => return Err(error),
                        };
                        let Some(pending) = &lease.pending_update else {
                            return Err(topology("state rebuilding has no accepted operation"));
                        };
                        if lease.applied_update.as_ref() == Some(&pending.operation_id)
                            && (!lease.attempted || !graph.deferred_activation.contains(&component))
                        {
                            return Ok(None);
                        }
                        if pending.plan.mode != crate::graph::ComponentUpdateMode::Recreate
                            || pending.plan.data == crate::graph::ComponentUpdateData::Preserve
                        {
                            return Err(topology("state rebuilding requires an accepted data reconstruction"));
                        }
                        let stopped = graph.deferred_activation.contains(&component);
                        drop(lease);
                        Ok(Some((selected, stopped)))
                    })();
                    match result {
                        Ok(Some((selected, stopped))) => operations.starting.push(Starting {
                            revision: graph.snapshot.revision,
                            force: selected.clone(),
                            pending: selected.clone(), selected,
                            outcomes: BTreeMap::new(), reply: Some(reply),
                            cancellation: None,
                            stop_after_rebuild: stopped, rebuild_query: Some(component),
                        }),
                        Ok(None) => { let _ = reply.send(Ok(StartReport {
                            revision: graph.snapshot.revision, summary: OperationSummary::Completed,
                            components: BTreeMap::new(),
                        })); }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::StopMembers { members, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::StopMembers { members, reply }).await?;
                }
                Some(Command::HandleStop { component, generation, reply }) => {
                    submit_handle_request(graph, operations, controls, cancel, HandleRequest::Stop { component, generation, reply }).await?;
                }
                Some(Command::Preview { revision, changes, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| reconcile::preview(graph, changes));
                    let _ = reply.send(result);
                }
                Some(Command::RecoveryReport { requirement, reply }) => {
                    let _ = reply.send(graph.recovery_report(&requirement));
                }
                Some(Command::Reconcile { preview, bindings, management_access, activation, reply }) => {
                    let permission = configuration_access(graph, management_access).and_then(|_| {
                        for id in preview.created() {
                            graph.check_identity_admission(id, false)?;
                        }
                        if !management_access {
                            reconcile::check_protected(graph, &preview)?;
                        }
                        Ok(())
                    });
                    let result = match permission {
                        Ok(()) => reconcile::execute(graph, operations, controls, cancel, preview, bindings, commands).await,
                        Err(error) => Err(error),
                    };
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        // Accepted replacement owns its continuation even if the caller
                        // disappears. Carry the stop epoch all the way to activation.
                        if let Some((id, guard)) = activation.filter(|(_, guard)| !guard.is_cancelled()) {
                            if graph.observed().components.get(&id).is_some_and(|node| {
                                node.failure.is_none()
                                    && !(node.lifecycle_requested && node.lifecycle == ComponentLifecycle::Stopped)
                            }) {
                                if let Some(index) = graph.ids.get(&id) {
                                    graph.deferred_activation.remove(&id);
                                    operations.pending_auto_start.insert(*index, PendingActivation {
                                        force: true, cancellation: Some(guard),
                                    });
                                }
                            }
                        }
                    }
                    // Bind the edges of the members this reconciliation
                    // created before reporting, so its caller never sees them
                    // still binding.
                    if result.as_ref().is_ok_and(|report| report.committed) {
                        if let Err(error) = bind_dirty_dependencies(graph, operations, controls, cancel, commands).await {
                            let _ = reply.send(result);
                            return Err(error);
                        }
                    }
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    let _ = reply.send(result);
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::Start { revision, selection, force, reply }) => {
                    if reply.is_closed() { return Ok(()); }
                    let valid = check_revision(graph, revision).and_then(|_| {
                        let selected = select(graph, &selection)?;
                        if graph.retirement_active() || operations.conflicts(&selected, true) {
                            Err(GraphError::OperationInProgress)
                        } else { Ok(selected) }
                    });
                    match valid {
                        Ok(selected) => {
                            for index in &selected {
                                graph.deferred_activation.remove(graph.nodes[*index].descriptor.id());
                            }
                            // A request starts the count of the graph's own retries again.
                            super::observations::reset_retries(graph, &selected);
                            operations.begin_start(graph, selected, Some(reply), force);
                        }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::StopForShutdown { revision, reply }) => {
                    if let Err(error) = check_revision(graph, revision) {
                        let _ = reply.send(Err(error));
                    } else {
                        operations.terminal_stop = true;
                        let members = graph.observed().components.iter()
                            .map(|(id, node)| (id.clone(), node.generation)).collect();
                        submit_handle_request(graph, operations, controls, cancel,
                            HandleRequest::StopMembers { members, reply }).await?;
                    }
                }
                Some(Command::Stop { revision, selection, reply }) => {
                    let valid = check_revision(graph, revision).and_then(|_| {
                        let selected = select(graph, &selection)?;
                        if operations.conflicts(&selected, false) { Err(GraphError::OperationInProgress) }
                        else { Ok(selected) }
                    });
                    match valid {
                        Ok(selected) => {
                            graph.deferred_activation.extend(selected.iter().map(|index| graph.nodes[*index].descriptor.id().clone()));
                            super::observations::reset_retries(graph, &selected);
                            operations.begin_drain(graph, selected, DrainReply::Stop(reply));
                        }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::ForceCancel { revision, selection, reply }) => {
                    let selected = check_revision(graph, revision).and_then(|_| {
                        if graph.retirement_active() { return Err(GraphError::OperationInProgress); }
                        if graph.pending_metadata.keys().any(|(_, plugin)| !plugin) {
                            return Err(GraphError::OperationInProgress);
                        }
                        let selected = select(graph, &selection)?;
                        if !selected.is_disjoint(&operations.retiring) { return Err(GraphError::OperationInProgress); }
                        Operations::force_scope(graph, &selected)?;
                        Ok(selected)
                    });
                    match selected {
                        Ok(selected) => operations.begin_force_cancel(graph, selected, reply)?,
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::Quiesce { revision, selection, reply }) => {
                    match check_revision(graph, revision).and_then(|_| select(graph, &selection)) {
                        Ok(selected) if selected.iter().any(|index| operations.active.get(index)
                            .is_some_and(|active| active.operation != Operation::Process)) => {
                            let _ = reply.send(Err(GraphError::OperationInProgress));
                        }
                        Ok(selected) => operations.begin_drain(graph, selected, DrainReply::Quiesce(reply)),
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::Policy { revision, component, policy, management_access, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| {
                        component_configuration_access(graph, management_access, &component)?;
                        let index = graph.ids.get(&component)
                            .ok_or_else(|| topology(format!("unknown component {component}")))?;
                        if operations.conflicts(&BTreeSet::from([*index]), true) {
                            return Err(GraphError::OperationInProgress);
                        }
                        if graph.snapshot.lifecycle_policies.get(&component) != Some(&policy) {
                            graph.snapshot.revision = GraphRevision(graph.snapshot.revision.0.checked_add(1)
                                .ok_or_else(|| GraphError::internal("graph revision exhausted"))?);
                            graph.snapshot.lifecycle_policies.insert(component, policy);
                            graph.publish_desired();
                            update(graph, |state| state.revision = graph.snapshot.revision);
                        }
                        Ok(graph.snapshot.revision)
                    });
                    let _ = reply.send(result);
                }
                Some(Command::Health { revision, observation, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| {
                        let state = graph.observed();
                        let node = state.components.get(&observation.component).ok_or(GraphError::StaleGeneration)?;
                        if node.generation != observation.generation || node.operation != observation.operation {
                            return Err(GraphError::StaleGeneration);
                        }
                        update(graph, |state| {
                            let node = state.components.get_mut(&observation.component).expect("validated component");
                            node.health = observation.health;
                            node.revision = state.revision;
                            node.transition_time = Utc::now();
                            let edges = state.outgoing_relationships(&observation.component)
                                .filter(|(_, observed)| observed.binding == BindingState::Bound
                                    && observed.availability != DataAvailability::Exhausted
                                )
                                .map(|(edge, _)| edge.clone()).collect::<Vec<_>>();
                            for edge in edges {
                                    state.relationships.get_mut(&edge).expect("outgoing relationship").availability = match observation.health {
                                        ComponentHealth::Unknown => DataAvailability::Unknown,
                                        ComponentHealth::Healthy => DataAvailability::Available,
                                        ComponentHealth::Degraded | ComponentHealth::Unavailable => DataAvailability::Unavailable,
                                    };
                            }
                        });
                        Ok(())
                    });
                    if result.is_ok() {
                        let notification = match observation.health {
                            ComponentHealth::Healthy => Some(crate::graph::ControlNotification::Available),
                            ComponentHealth::Degraded | ComponentHealth::Unavailable =>
                                Some(crate::graph::ControlNotification::Unavailable {
                                    reason: format!("component health is {:?}", observation.health),
                                }),
                            ComponentHealth::Unknown => None,
                        };
                        if let Some(notification) = notification {
                            operations.notify_availability(graph.ids[&observation.component], notification);
                        }
                    }
                    let _ = reply.send(result);
                }
                None => unreachable!("a received command is present"),
        }
        Ok(())
    })
    .boxed()
}

/// Whether the built component `id` holds a recreation it has not applied and
/// cannot apply yet, because it is stopped and its start waits: either it is
/// blocked, without a failure, on the dependencies it waits for (a producer
/// not yet declared or bound), or it holds a state rebuild and a
/// `RequiresRunning` producer does not run. It applies the update when it
/// next starts.
fn deferred_update(graph: &Graph, id: &ComponentId, lease: &super::instance::Instance) -> bool {
    let observed = graph.observed();
    let Some(update) = lease.pending_update.as_ref().filter(|update| {
        update.plan.mode == crate::graph::ComponentUpdateMode::Recreate
            && lease.applied_update.as_ref() != Some(&update.operation_id)
    }) else {
        return false;
    };
    let Some(node) = observed
        .components
        .get(id)
        .filter(|node| node.lifecycle == ComponentLifecycle::Stopped && node.failure.is_none())
    else {
        return false;
    };
    if !lease.component.is_constructed() || lease.disposed {
        return false;
    }
    match node.realization {
        RealizationState::Blocked => true,
        RealizationState::Created => {
            update.plan.data != crate::graph::ComponentUpdateData::Preserve
                && graph.snapshot.edges.iter().any(|edge| {
                    &edge.definition.to.component == id
                        && edge.policy.activation
                            == crate::graph::ActivationCoupling::RequiresRunning
                        && observed
                            .components
                            .get(&edge.definition.from.component)
                            .is_none_or(|node| node.lifecycle != ComponentLifecycle::Running)
                })
        }
        _ => false,
    }
}

/// Whether the built, stopped component `id` holds an update it applies when
/// it next starts: a deferred recreation ([`deferred_update`]), or an
/// in-place update, which needs a running object.
fn held_update(graph: &Graph, id: &ComponentId, lease: &super::instance::Instance) -> bool {
    deferred_update(graph, id, lease)
        || lease.pending_update.as_ref().is_some_and(|update| {
            update.plan.mode == crate::graph::ComponentUpdateMode::InPlace
                && lease.applied_update.as_ref() != Some(&update.operation_id)
                && lease.initialized
                && !lease.attempted
                && !lease.disposed
                && lease.component.is_constructed()
                && graph.observed().components.get(id).is_some_and(|node| {
                    node.lifecycle == ComponentLifecycle::Stopped
                        && node.realization == RealizationState::Created
                        && node.failure.is_none()
                })
        })
}
