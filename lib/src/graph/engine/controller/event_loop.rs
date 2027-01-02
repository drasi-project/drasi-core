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
use drasi_contracts::contract::Loss;

/// What a reconciliation has to do.
enum Next {
    Change(Box<reconcile::ReconciliationPreview>),
    Nothing,
}

pub(in crate::graph::engine) async fn run(
    graph: &mut Graph,
    cancel: &mut watch::Receiver<bool>,
    commands: CommandReceiver,
    auto_start: bool,
) -> GraphResult<()> {
    let mut operations = Operations::default();
    let ended = controls(graph, &mut operations, cancel, commands, auto_start).await;
    let kept = std::mem::take(&mut operations.kept).into_iter();
    let to_erase = kept.filter_map(|(id, erases)| erases.then_some(id));
    graph.to_erase = to_erase.collect();
    ended
}

async fn controls(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    mut commands: CommandReceiver,
    auto_start: bool,
) -> GraphResult<()> {
    if *cancel.borrow() {
        return Err(GraphError::Cancelled);
    }
    deploy(graph, cancel, operations).await?;
    let metadata_changes = graph.metadata_changes.clone();
    if auto_start {
        operations.begin_start(
            graph,
            select(graph, &GraphSelection::All)?,
            None,
            StartedBy::Person,
        );
    } else {
        graph.state.send_replace(GraphState::Ready);
    }
    'controller: loop {
        tokio::task::consume_budget().await;
        if *cancel.borrow() {
            return Err(GraphError::Cancelled);
        }
        if graph.data_flow.store_has_failed() {
            begins_anew(graph, operations, cancel).await?;
            continue;
        }
        if let Some(command) = graph.pending_exclusive_commands.pop_front() {
            handle_command(graph, operations, cancel, command, &mut commands).await?;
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
        // After the builds of what had no room have begun, so the graph is not at rest in between.
        if operations.follows_the_store(graph)? {
            continue;
        }
        if !graph.pending_exclusive_commands.is_empty() {
            continue;
        }
        // Finished groups free the controller for queued requests, and a
        // request that begins may finish at once, so repeat until none begins.
        loop {
            operations.advance_drains(graph)?;
            let released_start = operations.advance_start(graph)?;
            operations.advance_stop(graph)?;
            operations.advance_switches(graph)?;
            if released_start {
                // The completed group may have blocked deferred connection binding.
                continue 'controller;
            }
            if !begin_handle_requests(graph, operations, cancel).await? {
                break;
            }
        }
        if open_change::advance(graph, operations, cancel, &mut commands).await? {
            continue;
        }
        if auto_start
            && operations.open.is_none()
            && operations.active.is_empty()
            && operations.staging.is_empty()
            && operations.switches_rest(graph)
            && operations.starting.is_empty()
            && operations.stopping.is_empty()
            && operations.draining.is_empty()
            && operations.retirements.is_empty()
            && graph.tasks.resources.is_empty()
            && operations.pending_creation.is_empty()
            && operations.pending_auto_start.is_empty()
            && operations.failure_stop.is_empty()
            && operations.stop_again.is_empty()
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
        operations.publish_next_steps(graph);
        let deadline = operations.next_deadline();
        let log = next_of_the_log(graph);
        tokio::select! {
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            () = log => log_goes_on(graph, operations, cancel).await?,
            _ = metadata_changes.notified() => publish_changes(graph),
            job = graph.tasks.resources.next(), if !graph.tasks.resources.is_empty() => {
                if let Err(error) = super::super::resource_tasks::complete(graph, &job) {
                    log::debug!("Resource callback completed with a retained failure: {error}");
                }
                operations.dependencies_changed();
            }
            _ = drain_deadline(deadline) => {},
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion {
                    operations.complete(graph, completion)?;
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
                handle_command(graph, operations, cancel, command, &mut commands).await?;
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
    cancel: &'a mut watch::Receiver<bool>,
    command: Command,
    commands: &'a mut CommandReceiver,
) -> BoxFuture<'a, GraphResult<()>> {
    let scope =
        crate::observability::ExecutionScope::capture().with_context(commands.context.clone());
    scope.scope(async move {
        if operations.reconciliation.as_ref().is_some_and(|reservation| !reservation.committed) {
            let key = match &command {
                Command::ObservePlugin { component, generation, .. } =>
                    Some((component.clone(), *generation)),
                _ => None,
            };
            if let Some((component, generation)) = key {
                if graph.observed().components.get(&component).is_some_and(|node| node.generation == generation) {
                    if let Some(previous) = graph.pending_metadata.insert(component, command) {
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
                    | Command::OpenChange { .. }
                    | Command::StopForShutdown { .. }
                    | Command::CompletedUpdates { .. }
                    | Command::ConfirmUpdates { .. }
            ) && graph.pending_exclusive_commands.len() < COMMAND_CAPACITY
            {
                graph.pending_exclusive_commands.push_back(command);
            } else if let Command::StartMembers { members, reply } = command {
                submit_handle_request(graph, operations, cancel, HandleRequest::StartMembers { members, reply }).await?;
            } else if let Command::HandleStart { component, generation, asked, another, reply } = command {
                submit_handle_request(graph, operations, cancel, HandleRequest::Start { component, generation, asked, another, reply }).await?;
            } else if let Command::StopMembers { members, reply } = command {
                instance_stops(graph);
                submit_handle_request(graph, operations, cancel, HandleRequest::StopMembers { members, reply }).await?;
            } else if let Command::HandleStop { component, generation, reply } = command {
                submit_handle_request(graph, operations, cancel, HandleRequest::Stop { component, generation, took_back: false, reply }).await?;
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
                Some(Command::CaughtUp(reply)) => {
                    let _ = reply.send(());
                }
                Some(Command::Rename { component, generation, name, management_access, reply }) => {
                    let result = configuration_access(graph, management_access)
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
                        let id = graph.nodes[index].descriptor.id();
                        if starts_automatically(&graph.snapshot, id) {
                            set_to_run(graph, [id], true);
                            operations.pending_auto_start.insert(index, Default::default());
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
                Some(Command::ReconcileComponents { mut previous, mut desired, mut bindings, activation, mut delete_owned_resources, mut updates, at_once, is_between, reply }) => {
                    // A failure of the open change is told before the graph tries again.
                    operations.tells_failures(graph);
                    let (accepted, mut first) = (desired.clone(), BTreeSet::new());
                    if !is_between {
                        first = operations.leave_first(graph, &desired);
                        desired.holds_back(&first);
                        operations.stay(graph, |id| desired.has_component(id));
                    }
                    updates.retain(|id, _| !first.contains(id) && !operations.is_changed_by_the_open_change(id));
                    let asked = match is_between || operations.open.is_some() {
                        true => BTreeSet::new(),
                        false => reconcile::cut_before_the_plan(graph, operations, &desired, &at_once, &updates),
                    };
                    let (mut kept, mut waiting) = (BTreeSet::new(), BTreeMap::new());
                    let prepared = async {
                        // While a change is open the graph has other settings than its owner.
                        let current = graph.snapshot.select(GraphSelection::All)?;
                        let mut known = match operations.open.is_some() {
                            true => current,
                            false => desired.clone(),
                        };
                        let affected = previous.components.iter().chain(&desired.components).chain(&known.components)
                            .filter_map(|node| graph.ids.get(node.descriptor.id()).copied()).collect();
                        reconcile::settle_failure_stops(graph, operations, cancel, commands, &affected).await?;
                        // What such a component does next comes with a later retry.
                        let stopped_again = reconcile::stop_again(graph, operations, cancel, commands, &known).await?;
                        let current = graph.snapshot.select(GraphSelection::All)?;
                        operations.gives_what_was_left(graph, &mut previous, &desired);
                        let mut target = match operations.keeps_the_change(graph, &previous, &desired, is_between)? {
                            Some(target) => {
                                known = target.clone();
                                target
                            }
                            None => crate::management::compose_definition(current.clone(), &previous, &desired)
                                .map_err(|error| GraphError::topology_cause("cannot compose the desired definition", error))?,
                        };
                        for id in operations.kept.keys().filter(|id| !known.has_component(id)) {
                            target.remove_with_its_resources(id, &desired);
                        }
                        known.components.retain(|node| !operations.kept.contains_key(node.descriptor.id()));
                        kept = operations.keeps_removals(graph, &current, &mut target, &mut delete_owned_resources);
                        waiting = target.waits_for_what_is_kept(&desired, &current, &kept);
                        for (id, update) in operations.owed_updates(graph, &target.components) {
                            if !kept.contains(&id) { updates.entry(id).or_insert(update); }
                        }
                        updates.retain(|id, _| !waiting.contains_key(id));
                        // One that waits is built again as it is, and not as it is to be.
                        known.components.retain(|node| !waiting.contains_key(node.descriptor.id()));
                        let as_they_are = target.components.iter().filter(|node| waiting.contains_key(node.descriptor.id()));
                        known.components.extend(as_they_are.cloned());
                        // An object that stays has its resources as they were.
                        bindings.resource_constructors.retain(|id, _| target.has_whole(&desired, id));
                        let mut changes = Vec::new();
                        // An accepted update of an unchanged component (a
                        // rebuild that cascades to it, 7.3) is applied too.
                        if !crate::management::equivalent(&current, &target).map_err(|error| GraphError::internal_cause("cannot compare definitions", error))?
                            || updates.keys().any(|id| graph.ids.contains_key(id))
                            || !bindings.resource_constructors.is_empty()
                            || bindings.component_types.component_types.iter().any(|(id, component_type)| {
                                graph.component_types.get(id).is_none_or(|current| !Arc::ptr_eq(current, component_type))
                            })
                        {
                            changes.push(reconcile::DesiredMutation::SetTopology(target));
                            if !kept.is_empty() {
                                changes.push(reconcile::DesiredMutation::PutBack { stay: kept.clone(), rebuild: BTreeSet::new(), leaves: kept.clone() });
                            }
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
                        let observed = graph.observed();
                        let requested = graph.retry_requests.lock_recover().clone();
                        let mut retry_counts = BTreeMap::new();
                        for node in &known.components {
                            // The exchange that comes next or goes on is the retry, and so is
                            // the new object when the one that is there is not started again: it
                            // is damaged, or has refused its settings. Until then any other one
                            // goes on with the object that it has (`canStart`). A request also
                            // builds one again that could not be built.
                            let switching = graph.ids.get(node.descriptor.id()).copied()
                                .filter(|index| graph.components[*index].is_switching());
                            if let Some(index) = switching {
                                if requested.contains(node.descriptor.id()) {
                                    operations.retry_new_object(graph, index);
                                }
                                let needs_another = observed.components.get(node.descriptor.id())
                                    .is_some_and(|it| it.is_damaged() || it.update_failed());
                                if operations.holds_starts(index)
                                    || graph.components[index].is_exchanging()
                                    || needs_another && operations.switch_goes_on(graph, index)
                                {
                                    continue;
                                }
                            }
                            // A panic damaged the object, so a start that a person
                            // asks for takes a new one. The graph cannot build an
                            // object that a program supplied. One that was to go, and
                            // whose `dispose` has failed, is not started again either.
                            let is_to_go = |it: &ObservedComponent| {
                                it.state() == crate::graph::LifecycleState::Disposing && it.clean_up_failed()
                            };
                            if requested.contains(node.descriptor.id())
                                && !node.construction.is_supplied()
                                && observed.components.get(node.descriptor.id()).is_some_and(|it| it.is_damaged() || is_to_go(it))
                            {
                                retry_counts.insert(node.descriptor.id().clone(), 0);
                                changes.push(reconcile::DesiredMutation::ReplaceComponent(node.clone()));
                                continue;
                            }
                            // A retry request for a failed creation builds the
                            // component again whatever its failure
                            // (`requestCreateAgain` in `spec/component_state.qnt`);
                            // the graph's own retries are only for a failure
                            // that can pass. An object a program supplied is not
                            // built by the graph, so its failure stays.
                            if let Some(state) = observed.components.get(node.descriptor.id()).filter(|state| {
                                !stopped_again.contains(node.descriptor.id())
                                    && state.state() != crate::graph::LifecycleState::Stopping
                                    && state.retried_by_reconciliation()
                                    || (state.is_failed_creation()
                                        && requested.contains(node.descriptor.id()))
                            }).filter(|state| !(state.is_failed_creation() && node.construction.is_supplied())) {
                                // The graph tries a component again by itself
                                // only up to its retry limit: then the
                                // component stays failed until a request
                                // (`spec/component_state.qnt`).
                                let count = if requested.contains(node.descriptor.id()) { 0 } else {
                                    if !observed.retries_by_itself(state) { continue; }
                                    state.retries + 1
                                };
                                retry_counts.insert(node.descriptor.id().clone(), count);
                                changes.push(reconcile::DesiredMutation::Retry(GraphSelection::Exact(vec![node.descriptor.id().clone()])));
                            }
                        }
                        // A request for a component that this pass does not
                        // retry (a started component whose failure cannot
                        // pass, or one with no failure) is dropped.
                        // One for a clean-up stays until the clean-up begins again.
                        graph.retry_requests.lock_recover().retain(|id| retry_counts.contains_key(id)
                            || observed.components.get(id).is_some_and(ObservedComponent::clean_up_failed));
                        if changes.is_empty() { Ok(Next::Nothing) }
                        else {
                            let mut preview = loop {
                                let preview = reconcile::preview_with_updates(graph, changes.clone(), updates.clone())?;
                                if !reconcile::settle_operations(graph, operations, cancel, commands, &preview).await? {
                                    break preview;
                                }
                                // A component can have got its new object meanwhile. That one
                                // did not fail, or has a failure of its own.
                                let now = graph.observed();
                                let since = |it: &ObservedGraph, id: &ComponentId| {
                                    let node = it.components.get(id);
                                    node.and_then(|node| node.failure.as_ref()).map(|failure| failure.timestamp)
                                };
                                changes.retain(|change| {
                                    let reconcile::DesiredMutation::Retry(GraphSelection::Exact(ids)) = change else { return true };
                                    let stays = ids.iter().all(|id| since(&now, id) == since(&observed, id));
                                    retry_counts.retain(|id, _| stays || !ids.contains(id));
                                    stays
                                });
                                if changes.is_empty() {
                                    return Ok(Next::Nothing);
                                }
                            };
                            if !delete_owned_resources.is_subset(preview.removed()) {
                                return Err(topology("state removal requires an explicitly removed member"));
                            }
                            preview.delete_owned_resources = delete_owned_resources;
                            preview.stops_at_once(at_once);
                            // One that gets a new object is not started here, so this is no try.
                            // But when it has refused its settings, that object is the try, unless
                            // it is for newer ones.
                            let is_a_try = |id: &ComponentId| {
                                let slot = graph.ids.get(id).map(|index| &graph.components[*index]);
                                let has_refused = observed.components.get(id).is_some_and(ObservedComponent::update_failed);
                                has_refused && updates.get(id).is_none_or(|update| {
                                    slot.is_some_and(|slot| slot.has_refused(&update.operation_id))
                                })
                            };
                            for (id, count) in &mut retry_counts {
                                if preview.beside().contains(id) && !is_a_try(id) { *count = count.saturating_sub(1); }
                            }
                            preview.retried.extend(retry_counts);
                            Ok(Next::Change(Box::new(preview)))
                        }
                    }.await;
                    let was = graph.snapshot.select(GraphSelection::All)?;
                    // One that leaves first and cannot leave yet waits for nobody else.
                    waiting.extend(first.intersection(&kept).map(|id| (id.clone(), BTreeSet::from([id.clone()]))));
                    let held_back = super::super::registry::held_back(&waiting, &accepted);
                    let waiting = waiting.into_keys().collect();
                    let result = match prepared {
                        Ok(Next::Change(preview)) => {
                            let report = reconcile::execute(graph, operations, cancel, *preview, bindings, commands).await;
                            report.map(|report| reconcile::ReconciliationReport { kept, waiting, ..report })
                        }
                        Ok(Next::Nothing) => Ok(reconcile::ReconciliationReport {
                            kept,
                            waiting,
                            ..reconcile::ReconciliationReport::unchanged(graph)
                        }),
                        Err(error) => Err(error),
                    };
                    if !matches!(&result, Err(GraphError::Cancelled)) {
                        reconcile::goes_on(graph, operations, &asked);
                    }
                    let result = match result {
                        Ok(report) if report.committed => {
                            let has = graph.snapshot.select(GraphSelection::All)?;
                            if !is_between {
                                operations.follows_the_pass(graph, [&was, &has], [&previous, &desired]);
                                if *graph.held_back != held_back {
                                    graph.held_back = Arc::new(held_back);
                                    publish_changes(graph);
                                }
                            }
                            open_change::activate(graph, operations, activation);
                            let brings_them_next = first.iter().any(|id| !has.has_component(id));
                            Ok(reconcile::ReconciliationReport { has: Some(has.into()), brings_them_next, ..report })
                        }
                        result => result,
                    };
                    operations.starts_what_was_retried(graph);
                    // The caller sees the starts that are still to come (P12).
                    operations.publish_next_steps(graph);
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    let _ = reply.send(result);
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::OpenChange { change, reply }) => {
                    let result = open_change::open(graph, operations, cancel, commands, *change).await;
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    operations.publish_next_steps(graph);
                    let _ = reply.send(result);
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::ApplyChange { activation, reply }) => {
                    let _ = reply.send(operations.apply_when_prepared(activation));
                }
                Some(Command::PutBackChange { reply }) => {
                    let _ = reply.send(operations.asks_for_the_put_back());
                }
                Some(Command::EndChange { reply }) => {
                    let result = operations.ends_the_change(graph);
                    operations.publish_next_steps(graph);
                    let _ = reply.send(result);
                }
                Some(Command::CompletedUpdates { expected, reply }) => {
                    let result = (|| {
                        let mut completed = Vec::new();
                        for expected in expected {
                            let Some(&index) = graph.ids.get(&expected.component_id) else {
                                completed.push(expected);
                                continue;
                            };
                            // A refusal is the end of the update too (U4), once what it ends has
                            // ended: before that the graph has a step to take (P12).
                            let slot = &graph.components[index];
                            if slot.has_taken(&expected.operation_id)
                                || slot.has_refused(&expected.operation_id)
                                    && !operations.active.contains_key(&index)
                            {
                                completed.push(expected);
                                continue;
                            }
                            // It is complete when its object is the active one.
                            if graph.components[index].is_switching_to(&expected.operation_id) {
                                continue;
                            }
                            let lease = match graph.components[index].take() {
                                Ok(lease) => lease,
                                Err(GraphError::OperationInProgress) => continue,
                                Err(error) => return Err(error),
                            };
                            // An update of a component that is not built has
                            // nothing to apply to: it is built from the new
                            // configuration.
                            let built = lease.component.is_constructed()
                                && !lease.disposed
                                && graph.observed().components[&expected.component_id].realization
                                    != RealizationState::CreationFailed;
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
                            // An update in place is complete when the object has it, whatever
                            // the component waits for or has on record.
                            let is_in_place = lease.pending_update.as_ref()
                                .is_some_and(|update| update.plan.loses == Loss::None);
                            if lease.applied_update.as_deref() == Some(expected.operation_id.as_str())
                                && !operations.active.contains_key(&index)
                                && (is_in_place || graph.observed().components[&expected.component_id].failure.is_none())
                                && !operations.stopping.iter().any(|group| group.selected.contains(&index))
                                && (is_to_run(graph, &expected.component_id)
                                    || lease.pending_update.as_ref().is_none_or(|update|
                                        update.plan.loses < Loss::Data)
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
                Some(Command::RetryNewObject { component, reply }) => {
                    let index = graph.ids.get(&component).copied();
                    let retried = index.is_some_and(|index| operations.retry_new_object(graph, index));
                    // Who asked sees that it is under way.
                    operations.publish_next_steps(graph);
                    let _ = reply.send(retried);
                }
                Some(Command::ConfirmUpdates { completed, reply }) => {
                    let mut resume = BTreeSet::new();
                    for completed in completed {
                        let Some(&index) = graph.ids.get(&completed.component_id) else { continue };
                        if graph.components[index].confirms(&completed.operation_id) {
                            resume.insert(completed.component_id);
                        }
                    }
                    if let Err(error) = reconcile::resume(graph, operations, &resume) {
                        // The component has the failure. It is no answer to this.
                        log::error!("A component does not go on after its update: {error}");
                    }
                    operations.dependencies_changed();
                    let _ = reply.send(Ok(()));
                }
                Some(Command::InstanceStarts { reply }) => {
                    instance_starts(graph);
                    let _ = reply.send(());
                }
                Some(Command::HandleStart { component, generation, asked, another, reply }) => {
                    submit_handle_request(graph, operations, cancel, HandleRequest::Start { component, generation, asked, another, reply }).await?;
                }
                Some(Command::StartMembers { members, reply }) => {
                    submit_handle_request(graph, operations, cancel, HandleRequest::StartMembers { members, reply }).await?;
                }
                Some(Command::StopMembers { members, reply }) => {
                    instance_stops(graph);
                    submit_handle_request(graph, operations, cancel, HandleRequest::StopMembers { members, reply }).await?;
                }
                Some(Command::HandleStop { component, generation, reply }) => {
                    submit_handle_request(graph, operations, cancel, HandleRequest::Stop { component, generation, took_back: false, reply }).await?;
                }
                Some(Command::Preview { revision, changes, reply }) => {
                    let result = check_revision(graph, revision).and_then(|_| reconcile::preview(graph, changes));
                    let _ = reply.send(result);
                }
                Some(Command::Reconcile { preview, bindings, management_access, reply }) => {
                    let permission = configuration_access(graph, management_access).and_then(|_| {
                        for id in preview.created() {
                            graph.check_identity_admission(id)?;
                        }
                        Ok(())
                    });
                    let switches = preview.beside().clone();
                    let result = match permission {
                        Ok(()) => reconcile::execute(graph, operations, cancel, preview, bindings, commands).await,
                        Err(error) => Err(error),
                    };
                    let cancelled = matches!(&result, Err(GraphError::Cancelled));
                    match result {
                        // The owner of the configuration does not wait for the switches: a
                        // newer definition can come meanwhile.
                        Ok(report) if report.committed && !management_access && !switches.is_empty() => {
                            operations.answering.push(Answering { components: switches, report, reply });
                        }
                        result => { let _ = reply.send(result); }
                    }
                    if cancelled { return Err(GraphError::Cancelled); }
                }
                Some(Command::Start { revision, selection, force, reply }) => {
                    if reply.is_closed() { return Ok(()); }
                    let valid = check_revision(graph, revision).and_then(|_| {
                        let selected = select(graph, &selection)?;
                        if operations.conflicts(&selected, true) {
                            Err(GraphError::OperationInProgress)
                        } else { Ok(selected) }
                    });
                    match valid {
                        Ok(selected) => {
                            let ids = selected.iter().map(|index| graph.nodes[*index].descriptor.id());
                            let ids: Vec<_> = ids.filter(|id| force || starts_automatically(&graph.snapshot, id)).collect();
                            set_to_run(graph, ids, true);
                            // A request starts the count of the graph's own retries again.
                            super::observations::reset_retries(graph, &selected);
                            operations.begin_start(graph, selected, Some(reply), StartedBy::Person);
                        }
                        Err(error) => { let _ = reply.send(Err(error)); }
                    }
                }
                Some(Command::StopForShutdown { revision, reply }) => {
                    if let Err(error) = check_revision(graph, revision) {
                        let _ = reply.send(Err(error));
                    } else {
                        operations.terminal_stop = true;
                        instance_stops(graph);
                        let members = graph.observed().components.iter()
                            .map(|(id, node)| (id.clone(), node.generation)).collect();
                        submit_handle_request(graph, operations, cancel,
                            HandleRequest::StopMembers { members, reply }).await?;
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
                        configuration_access(graph, management_access)?;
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
                None => unreachable!("a received command is present"),
        }
        Ok(())
    })
    .boxed()
}
