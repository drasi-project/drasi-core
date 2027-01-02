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

//! Launching one member's lifecycle operation, including live component updates.

use super::*;
use crate::graph::{
    component_stores::{made_with::Configured, ComponentStore},
    component_type::{names_its_store, open_store},
};

pub(super) async fn apply_component_update(
    lease: &mut InstanceLease,
    node: &NodeSnapshot,
    update: super::super::ComponentUpdateExecution,
    settings: serde_json::Value,
) -> GraphResult<()> {
    if lease.applied_update.as_ref() == Some(&update.operation_id) {
        return Ok(());
    }
    lease
        .component
        .settings_changed(settings)
        .await
        .map_err(|source| component_error(node, "apply update", source))?;
    lease.slot.owes_no_more(&update.operation_id);
    lease.applied_update = Some(update.operation_id);
    if !update.require_confirmation {
        lease.pending_update = None;
    }
    Ok(())
}

/// What a new object needs in the place of the active one, beside its [`Link`].
struct ItsPlace {
    configured: Configured,
    resources: BTreeMap<crate::graph::ResourceId, super::super::ResourceHandle>,
    limit: std::time::Duration,
}

/// Opens the store, and says whether the data has stayed ([`open_store`]).
async fn opens_a_store(
    store: Option<&ComponentStore>,
    place: &ItsPlace,
    node: &NodeSnapshot,
) -> GraphResult<bool> {
    let Some(store) = store else { return Ok(true) };
    let opened = open_store(store, &place.configured, &place.resources).await;
    opened.map_err(|error| super::build::of_its_store(node, error))
}

async fn in_its_time<T>(
    place: &ItsPlace,
    opens: impl std::future::Future<Output = GraphResult<T>>,
    node: &NodeSnapshot,
) -> GraphResult<T> {
    let opened = tokio::time::timeout(place.limit, opens).await;
    opened.map_err(|_| {
        let its = names_its_store(&place.configured.entry);
        let late = anyhow::anyhow!("{its} did not open within {:?}", place.limit);
        let late = crate::graph::LifecycleError::retryable(late);
        component_error(node, "open the store", late.into())
    })?
}

/// The object that came by an exchange gets the store and the data of the component: the
/// store closes for the object before it and opens for this one, so the two never have it
/// open together (rule 40), and the runner exchanges the two objects, with their plans and
/// inputs when these are not the same. A call after an error goes on where that one ended.
///
/// # Errors
///
/// Returns the error of the store, the refusal of the runner, and an error when both take
/// longer than the time limit.
async fn take_place(
    lease: &mut Instance,
    link: Option<&Link>,
    mut place: ItsPlace,
    node: &NodeSnapshot,
) -> GraphResult<()> {
    let Some(Unplaced {
        keeps_data,
        settings,
    }) = lease.unplaced.clone()
    else {
        return Ok(());
    };
    let link = link.ok_or_else(|| topology("a new object is not in the data flow"))?;
    place.configured.entry = (*settings.specification).clone();
    let opens = async {
        link.closes_the_store(keeps_data).await?;
        let store = link.store_for(settings.place.as_deref());
        opens_a_store(store.as_deref(), &place, node).await
    };
    let stays = in_its_time(&place, opens, node).await?;
    let keeps_data = keeps_data && stays;
    // The store knows it no more at the next call.
    if let Some(unplaced) = &mut lease.unplaced {
        unplaced.keeps_data = keeps_data;
    }
    if let Some(mut wired) = wired(Some(link), &mut lease.component)? {
        match &settings.place {
            Some(place) => wired.built_with(place)?,
            None => wired.built(keeps_data).await?,
        }
    }
    lease.unplaced = None;
    lease.kept = None;
    Ok(())
}

impl Operations {
    pub(super) fn launch(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
    ) -> GraphResult<()> {
        if matches!(operation, Operation::Create | Operation::Reconfigure) {
            self.pending_creation.remove(&index);
        }
        self.launch_cleanup(graph, index, operation, None)
    }

    pub(super) fn launch_cleanup(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        retirement: Option<Retirement>,
    ) -> GraphResult<()> {
        self.launch_guarded(graph, index, operation, retirement, None)
    }

    // INVARIANT: component; validated requirement
    #[allow(clippy::expect_used)]
    pub(super) fn launch_guarded(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        retirement: Option<Retirement>,
        start_guard: Option<crate::graph::instance::StartupCancellation>,
    ) -> GraphResult<()> {
        if operation.place() == Place::Staged {
            return Err(GraphError::internal(
                "a staged object has operations of its own",
            ));
        }
        // A dispose of a started object is two operations, so that each hook
        // runs in its own state (`spec/component_state.qnt`): the Stop here,
        // and the Dispose when that stop completes (`Operations::complete`).
        let dispose_follows = operation == Operation::Dispose
            && graph.components[index]
                .take()
                .is_ok_and(|lease| lease.attempted);
        let operation = if dispose_follows {
            Operation::Stop
        } else {
            operation
        };
        // The return of the stop and the exchange are one operation (rule 36).
        let exchange = (operation == Operation::Stop && !dispose_follows)
            .then(|| self.ready_switch(graph, index))
            .flatten();
        #[cfg(feature = "test-support")]
        let recorded = {
            use crate::test_support::reconciliation::ComponentOperation;
            let retired = retirement.map(|retirement| (retirement.reason, retirement.intent));
            match operation {
                Operation::Create => Some(ComponentOperation::Create),
                Operation::Reconfigure => Some(ComponentOperation::Reconfigure),
                Operation::Start => Some(ComponentOperation::Start),
                Operation::Stop => Some(ComponentOperation::Stop(retired)),
                Operation::Dispose => Some(ComponentOperation::Dispose(retired)),
                Operation::Process | Operation::Stage | Operation::Discard => None,
            }
        };
        let slot = &graph.components[index];
        if !operation.is_cleanup() {
            if let Some(cause) = slot.damage() {
                return Err(GraphError::Reported { cause });
            }
        }
        let mut lease = slot.take()?;
        let node = graph.nodes[index].clone();
        let generation = slot.generation();
        let scope = self.scope(graph, index, generation, operation)?;
        let epoch = OperationEpoch(
            graph.observed().components[&slot.id]
                .operation
                .0
                .checked_add(1)
                .ok_or_else(|| GraphError::internal("component operation epoch exhausted"))?,
        );
        let timeout = graph.cleanup_timeout;
        let construction_timeout = graph.construction_timeout;
        let activation_timeout = graph.activation_timeout;
        let context = BuildContext::new(graph, index);
        let telemetry = graph.observability.telemetry.clone();
        // The place of the component in the data flow.
        let link = graph.data_flow.link(&slot.id);
        let graph_side = link
            .as_ref()
            .filter(|_| operation == Operation::Create)
            .map(|link| link.graph_side());
        let component_store = link.as_ref().and_then(|link| link.store());
        let is_prepared = operation == Operation::Create
            && !lease.component.is_constructed()
            && slot.has_an_object_without_a_place();
        let needs_its_place = exchange.is_some() || lease.unplaced.is_some() || is_prepared;
        let has_a_use_for_its_store = matches!(
            operation,
            Operation::Create | Operation::Reconfigure | Operation::Start
        );
        let configured = (needs_its_place || has_a_use_for_its_store)
            .then(|| super::build::configured(graph, index))
            .flatten();
        let its_place = { configured.clone().filter(|_| needs_its_place) };
        let its_place = its_place.map(|configured| ItsPlace {
            configured,
            resources: graph.resource_handles.clone(),
            limit: graph.activation_timeout,
        });
        let has_run = graph.data_flow.has_run(&slot.id);
        let reconfiguration = if operation == Operation::Reconfigure {
            let specification = graph
                .snapshot
                .specifications
                .get(&slot.id)
                .cloned()
                .ok_or_else(|| topology("reconfiguration requires a specification"))?;
            let component_type = graph
                .component_types
                .get(&specification.implementation)
                .cloned()
                .ok_or_else(|| {
                    topology("the component type of a reconfiguration is not registered")
                })?;
            Some((Arc::new(specification), component_type))
        } else {
            None
        };
        let resolved_type = graph
            .snapshot
            .specifications
            .get(&slot.id)
            .and_then(|specification| graph.component_types.get(&specification.implementation))
            .cloned();
        // What is left of a component whose object goes before another one is built.
        let declaration = graph
            .snapshot
            .specifications
            .get(&slot.id)
            .zip(resolved_type.clone())
            .filter(|_| operation == Operation::Dispose)
            .map(|(specification, component_type)| NodeObject::Deferred {
                specification: Arc::new(specification.clone()),
                component_type,
            });
        let withdrawn = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let is_withdrawn = withdrawn.clone();
        let (asked, mut requests) = watch::channel(None);
        let (settings, new_settings) = mpsc::unbounded_channel();
        let identity = super::super::execution::Identity {
            slot: slot.clone(),
            place: Place::Active,
            epoch,
            phase: operation.phase(),
            action: operation.action(),
        };
        let work_identity = identity.clone();
        let lifecycle_parent = scope.parent();
        // The clean-up of a failed initialization is part of the creation and
        // has no state of its own. Every other dispose is Disposing.
        let disposing = operation == Operation::Dispose
            && retirement.map_or(lease.initialized, |retirement| {
                retirement.reason != crate::graph::DisposeReason::InitializationFailure
            });
        if disposing {
            publish_disposing(graph, &slot.id);
        }
        // A stop operation on a stopped component whose `stop` hook is not due
        // only releases what the graph holds for it: it has no state.
        let stop_hook_due = lease.attempted;
        update(graph, |state| {
            let observed = state.components.get_mut(&slot.id).expect("component");
            observed.operation = epoch;
            if operation != Operation::Process {
                observed.read_epoch = epoch;
            }
            observed.revision = state.revision;
            observed.transition_time = Utc::now();
            // Only a construction is Creating (`spec/component_state.qnt`).
            // An object that is built is not built again when a later run of
            // the graph finds it, and an update of an object in place leaves
            // the state as it is.
            if operation == Operation::Create
                && !matches!(
                    observed.realization,
                    RealizationState::Created | RealizationState::Blocked
                )
            {
                observed.realization = RealizationState::Creating;
                observed.deferred = false;
                observed.waiting_for.clear();
            } else if operation == Operation::Start {
                observed.lifecycle = ComponentLifecycle::Starting;
            } else if operation == Operation::Stop
                && (stop_hook_due
                    || is_started(observed)
                    // An exchange at rest is no stop.
                    || exchange.is_none() && observed.lifecycle != ComponentLifecycle::Stopped)
            {
                observed.lifecycle = ComponentLifecycle::Stopping;
            }
        });
        let future = async move {
            if !operation.is_cleanup() {
                if let Some(cause) = lease.slot.damage() {
                    return Err(GraphError::Reported { cause });
                }
            }
            let graph_side = graph_side.transpose()?;
            let now = tokio::time::Instant::now();
            let (starts_until, stops_until) = (now + activation_timeout, now + timeout);
            match operation {
                // The object that the component has gets the settings at once, whatever the
                // component waits for (`updateDue` in `spec/unit_change.qnt`).
                Operation::Reconfigure => {
                    let deadline = tokio::time::Instant::now() + construction_timeout;
                    let (specification, component_type) = reconfiguration
                        .ok_or_else(|| topology("reconfiguration requires a specification"))?;
                    let update = lease
                        .pending_update
                        .clone()
                        .ok_or_else(|| topology("component update has no accepted plan"))?;
                    if !lease.initialized || lease.disposal_started {
                        return Err(topology(
                            "component update requires an initialized, retained object",
                        ));
                    }
                    let settings = context
                        .settings(
                            &specification,
                            component_type.as_ref(),
                            deadline,
                            &work_identity,
                        )
                        .await;
                    if let (Err(_), Some(link)) = (&settings, &link) {
                        link.settings_have_no_value();
                    }
                    let settings = settings?;
                    let given = async {
                        // A `stop` that was cut can have left the object with the runner.
                        let mut late = None;
                        if let Some(mut wired) = wired(link.as_ref(), &mut lease.component)? {
                            let damaged = |message| work_identity.panic(Box::new(message));
                            late = wired.recover(damaged).await?;
                        }
                        if let Some(error) = late {
                            lease.late_failure = Some(lease.slot.preserve_failure(error));
                        }
                        // An object at rest writes no data, and its start tells the store.
                        let has_started = lease.attempted;
                        if let Some((store, configured)) = { component_store.as_deref() }
                            .zip(configured.as_ref())
                            .filter(|_| has_started)
                        {
                            context.starts_with(store, configured, true).await?;
                        }
                        super::super::observe(
                            &node,
                            crate::observability::ObservedOperation::Reconfigure,
                            &lifecycle_parent,
                            deadline,
                        )?
                        .run(apply_component_update(
                            &mut lease,
                            &node,
                            update,
                            super::super::specification::settings_value(&settings),
                        ))
                        .await
                    };
                    tokio::time::timeout_at(deadline, given)
                        .await
                        .map_err(|_| work_identity.interrupted("update timeout"))??;
                    check_descriptor(&lease.component, &node).map_err(|error| {
                        super::super::addition::validation_failure(node.descriptor.id(), error)
                    })
                }
                Operation::Create => {
                    let construction_deadline = tokio::time::Instant::now() + construction_timeout;
                    super::super::validate_role(&node.descriptor, node.role, node.completion)
                        .map_err(|error| {
                            super::super::addition::validation_failure(node.descriptor.id(), error)
                        })?;
                    if is_prepared {
                        let place = its_place.ok_or_else(|| {
                            topology("a prepared component requires a specification")
                        })?;
                        // It was built while its change was prepared, and it is kept when
                        // its store does not open.
                        let opens = opens_a_store(component_store.as_deref(), &place, &node);
                        in_its_time(&place, opens, &node).await?;
                        if let Some((object, side)) = lease.slot.takes_the_prepared() {
                            if let Some(graph_side) = graph_side.clone() {
                                side.is(graph_side);
                            }
                            lease.component = object;
                            lease.initialization_attempted = true;
                            lease.publish_built();
                            if let Some(mut wired) = wired(link.as_ref(), &mut lease.component)? {
                                wired.built(false).await?;
                            }
                            lease.kept = None;
                            lease.initialized = true;
                        }
                    }
                    let definition = if let NodeObject::Deferred {
                        specification,
                        component_type,
                    } = &lease.component
                    {
                        Some((specification.clone(), component_type.clone()))
                    } else if let NodeObject::Unresolved(definition) = &lease.component {
                        match &definition.construction {
                            super::super::ComponentConstruction::Factory(specification) => {
                                resolved_type.clone().map(|component_type| {
                                    (Arc::new(specification.clone()), component_type)
                                })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some((specification, component_type)) = definition {
                        if component_type.has_no_object() {
                            return Err(GraphError::Creation {
                                component: node.descriptor.id().clone(),
                                disposition: FailureDisposition::Terminal,
                                source: anyhow::anyhow!(
                                    "the object that the program supplied is gone, and the graph \
                                     cannot build another one; {}",
                                    crate::application::supplied::ADD_AGAIN
                                ),
                            });
                        }
                        let settings = context
                            .settings(
                                &specification,
                                component_type.as_ref(),
                                construction_deadline,
                                &work_identity,
                            )
                            .await?;
                        let configured = configured.map(|configured| Configured {
                            entry: (*specification).clone(),
                            ..configured
                        });
                        let (object, stays) = context
                            .build(
                                component_type.as_ref(),
                                &specification,
                                settings,
                                graph_side,
                                component_store.as_deref().zip(configured.as_ref()),
                                (construction_deadline, construction_timeout),
                            )
                            .await?;
                        if !stays {
                            // What the runner kept goes with it.
                            lease.kept = None;
                        }
                        lease.component = NodeObject::Component {
                            descriptor: specification.descriptor.clone(),
                            role: component_type.descriptor().role,
                            object: HeldObject::New(object, None),
                        };
                        lease.publish_built();
                    } else if let NodeObject::Unresolved(definition) = &lease.component {
                        if matches!(
                            definition.construction,
                            super::super::ComponentConstruction::Factory(_)
                        ) {
                            return Err(GraphError::Creation {
                                component: node.descriptor.id().clone(),
                                disposition: FailureDisposition::Retryable,
                                source: anyhow::anyhow!("component type is not registered"),
                            });
                        }
                        return Err(super::super::addition::validation_failure(
                            node.descriptor.id(),
                            GraphError::internal("component instance binding is missing"),
                        ));
                    }
                    if lease.component.role() != node.role {
                        return Err(super::super::addition::validation_failure(
                            node.descriptor.id(),
                            topology("constructed role differs from its declaration"),
                        ));
                    }
                    if !lease.initialized {
                        if lease.initialization_attempted || lease.disposal_started {
                            return Err(topology(
                                "failed initialization requires a newly constructed object",
                            ));
                        }
                        lease.initialization_attempted = true;
                        tokio::time::timeout_at(
                            construction_deadline,
                            lease.component.initialize(),
                        )
                        .await
                        .map_err(|_| work_identity.interrupted("initialization timeout"))?
                        .map_err(|source| component_error(&node, "initialize", source))?;
                        let kept = lease.kept;
                        if let Some(mut wired) = wired(link.as_ref(), &mut lease.component)? {
                            // An object from before it can have left the data (P6).
                            wired.built(kept.is_some()).await?;
                        }
                        lease.kept = None;
                        lease.initialized = true;
                    }
                    // The object is built from the accepted configuration, so it has the
                    // update already.
                    if let Some(update) = lease.pending_update.clone() {
                        lease.slot.owes_no_more(&update.operation_id);
                        lease.applied_update = Some(update.operation_id);
                        if !update.require_confirmation {
                            lease.pending_update = None;
                        }
                    }
                    lease.publish_built();
                    check_descriptor(&lease.component, &node).map_err(|error| {
                        super::super::addition::validation_failure(node.descriptor.id(), error)
                    })
                }
                Operation::Start => tokio::time::timeout_at(starts_until, async {
                    if !lease.initialized || lease.disposal_started {
                        return Err(topology("component is not initialized for activation"));
                    }
                    if lease.pending_update.as_ref().is_some_and(|update| {
                        update.require_confirmation
                            && lease.applied_update.as_ref() == Some(&update.operation_id)
                    }) {
                        return Err(topology("accepted update is awaiting durable completion"));
                    }
                    if lease.pending_update.is_some() {
                        return Err(topology("accepted update must complete before activation"));
                    }
                    if start_guard
                        .as_ref()
                        .is_some_and(|guard| guard.is_cancelled())
                    {
                        return Err(GraphError::StartSuperseded {
                            component: node.descriptor.id().clone(),
                        });
                    }
                    // A place that it takes now opens its store with this configuration.
                    let has_told_its_store = its_place.is_some();
                    if let Some(its_place) = its_place {
                        take_place(&mut lease, link.as_ref(), its_place, &node).await?;
                    }
                    // While its new object is not built, a component goes on with the
                    // object that it has, and that is as it was before the change.
                    let of_the_change = |lease: &InstanceLease| {
                        if lease.slot.is_switching() {
                            return Ok(());
                        }
                        check_descriptor(&lease.component, &node)
                    };
                    of_the_change(&lease)?;
                    if let Some((store, configured)) = { component_store.as_deref() }
                        .zip(configured.as_ref())
                        .filter(|_| !has_told_its_store && !lease.slot.is_switching())
                    {
                        context.starts_with(store, configured, has_run).await?;
                    }
                    if lease.attempted {
                        return Err(topology(
                            "unfinished activation must be stopped before reactivation",
                        ));
                    }
                    lease.attempted = true;
                    super::super::observe(
                        &node,
                        crate::observability::ObservedOperation::Start,
                        &lifecycle_parent,
                        starts_until,
                    )?
                    .run(lease.component.start())
                    .await
                    .map_err(|source| component_error(&node, "start", source))?;
                    of_the_change(&lease)
                })
                .await
                .map_err(|_| work_identity.interrupted("activation timeout"))?,
                Operation::Process => {
                    if lease
                        .pending_update
                        .as_ref()
                        .is_some_and(|update| update.require_confirmation)
                    {
                        return Err(topology("accepted update is awaiting durable completion"));
                    }
                    if lease.processing_paused {
                        tokio::time::timeout(activation_timeout, lease.component.resume())
                            .await
                            .map_err(|_| work_identity.interrupted("resume processing timeout"))?
                            .map_err(|source| {
                                component_error(&node, "resume processing", source)
                            })?;
                        lease.processing_paused = false;
                        let _changed = MetadataChange(&lease.slot);
                        lease
                            .slot
                            .processing_ready
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                    let slot = lease.slot.clone();
                    let mut new_settings = SettingsOfWork::new(new_settings);
                    // What comes after this start is the graph's own: the resume after a
                    // pause, for example.
                    let by = std::mem::replace(&mut lease.started_by, StartedBy::Graph);
                    let mut works = wired(link.as_ref(), &mut lease.component)?
                        .ok_or_else(|| topology("component has not been constructed"))?;
                    let damaged = |message| work_identity.panic(Box::new(message));
                    let result = works
                        .work(&slot, by, &mut requests, &mut new_settings, damaged)
                        .await;
                    result?;
                    if !is_withdrawn.load(std::sync::atomic::Ordering::Acquire)
                        && *requests.borrow() == Some(Ask::Pause)
                    {
                        lease.processing_paused = true;
                        lease
                            .slot
                            .processing_ready
                            .store(false, std::sync::atomic::Ordering::Release);
                        tokio::time::timeout(timeout, lease.component.pause())
                            .await
                            .map_err(|_| work_identity.interrupted("pause processing timeout"))?
                            .map_err(|source| component_error(&node, "pause processing", source))?;
                    }
                    Ok(())
                }
                Operation::Stop | Operation::Dispose => {
                    let stopped = tokio::time::timeout_at(stops_until, async {
                        let mut late = None;
                        let mut was_cut = false;
                        if let Some(mut wired) = wired(link.as_ref(), &mut lease.component)? {
                            let damaged = |message| work_identity.panic(Box::new(message));
                            late = wired.recover(damaged).await?;
                            was_cut = wired.was_cut();
                        }
                        if let Some(error) = late {
                            lease.late_failure = Some(lease.slot.preserve_failure(error));
                        }
                        if lease.attempted {
                            let failed = lease
                                .slot
                                .stop_aborts
                                .load(std::sync::atomic::Ordering::Acquire);
                            let mode = if failed || was_cut || lease.slot.damage().is_some() {
                                StopMode::Abort
                            } else {
                                StopMode::Drain
                            };
                            super::super::observe(
                                &node,
                                crate::observability::ObservedOperation::Stop,
                                &lifecycle_parent,
                                stops_until,
                            )?
                            .run(lease.component.stop(mode))
                            .await
                            .map_err(|source| component_error(&node, "stop", source))?;
                            if let Some(mut wired) = wired(link.as_ref(), &mut lease.component)? {
                                wired.rests().await?;
                            }
                            lease.attempted = false;
                            lease
                                .slot
                                .stop_aborts
                                .store(false, std::sync::atomic::Ordering::Release);
                            lease.processing_paused = false;
                            lease
                                .slot
                                .processing_ready
                                .store(true, std::sync::atomic::Ordering::Release);
                        }
                        let erase = retirement.is_some_and(|retirement| {
                            retirement.intent == crate::graph::StateIntent::Erase
                        });
                        // An unresolved/deferred declaration has no component-owned
                        // state. Its declared resource owners are still retired by
                        // reconciliation, including acquisitions retained after failure.
                        if erase
                            && !lease.component.is_constructed()
                            && (lease.initialization_attempted
                                || lease.attempted
                                || lease.disposal_started)
                        {
                            return Err(topology(
                                "unconstructed declaration has unfinished component lifecycle work",
                            ));
                        }
                        if operation == Operation::Dispose
                            && !lease.disposed
                            && lease.component.is_constructed()
                        {
                            let requested = retirement.unwrap_or_else(|| {
                                Retirement::preserve(if lease.initialized {
                                    crate::graph::DisposeReason::Shutdown
                                } else {
                                    crate::graph::DisposeReason::InitializationFailure
                                })
                            });
                            let begun = lease.retirement.get_or_insert(requested);
                            // The clean-up of a failed build goes on as it began, also when the
                            // component leaves (`cleansUpCreation`).
                            let is_of_a_build =
                                begun.reason == crate::graph::DisposeReason::InitializationFailure;
                            if begun.intent != requested.intent && !is_of_a_build {
                                return Err(topology("dispose retry changed its state intent"));
                            }
                            begun.loses_data |= requested.loses_data;
                            let retirement = *begun;
                            lease.disposal_started = true;
                            let data = match retirement.intent {
                                crate::graph::StateIntent::Preserve => Data::Keep,
                                crate::graph::StateIntent::Erase => Data::Erase,
                            };
                            lease
                                .component
                                .dispose(data)
                                .await
                                .map_err(|source| component_error(&node, "dispose", source))?;
                            let replaced =
                                retirement.reason == crate::graph::DisposeReason::Replacement;
                            let erases = retirement.intent == crate::graph::StateIntent::Erase;
                            let leaves = if replaced {
                                if retirement.loses_data || lease.is_to_begin_again() {
                                    Leaves::Nothing
                                } else {
                                    Leaves::ItsData
                                }
                            } else if erases {
                                Leaves::TheGraph
                            } else {
                                Leaves::ItsStore
                            };
                            let known = lease.component.held().and_then(|held| held.number());
                            if let Some(mut wired) = wired(link.as_ref(), &mut lease.component)? {
                                wired.disposed(leaves).await?;
                            }
                            lease.disposed = true;
                            lease.initialized = false;
                            if replaced {
                                lease.kept = known.or(lease.kept);
                                lease.unplaced = None;
                                if leaves == Leaves::Nothing {
                                    let kept = lease.kept.take().filter(|_| known.is_none());
                                    if let (Some(kept), Some(link)) = (kept, &link) {
                                        link.gives_up_the_data(kept).await?;
                                    }
                                }
                                if let Some(declaration) = declaration {
                                    let gone = std::mem::replace(&mut lease.component, declaration);
                                    destroys(node.descriptor.id(), gone);
                                    lease.publish_built();
                                }
                            }
                        }
                        Ok(())
                    })
                    .await
                    .map_err(|_| GraphError::StopTimeout {
                        component: node.descriptor.id().clone(),
                    });
                    stopped??;
                    // From the return of the stop to the exchange there is no await.
                    if let (Some((update, keeps_data)), Some(its_place)) = (exchange, its_place) {
                        let slot = lease.slot.clone();
                        let done = slot.exchange(&mut lease, &update, keeps_data, &telemetry);
                        if matches!(done, Ok(true)) {
                            let placed =
                                take_place(&mut lease, link.as_ref(), its_place, &node).await;
                            if let Err(error) = placed {
                                if let Some(it) = &mut *slot.exchanged.lock_recover() {
                                    it.not_placed = Some(error);
                                }
                            }
                        }
                    }
                    Ok(())
                }
                Operation::Stage | Operation::Discard => Err(GraphError::internal(
                    "a staged object has operations of its own",
                )),
            }
        };
        // The observation, execution-scope, tracing and abort wrappers below
        // move their inner future by value; boxing keeps those moves to one
        // pointer so unoptimized builds do not overflow 2 MiB worker stacks.
        let future = Box::pin(future);
        let (abort, registration) = AbortHandle::new_pair();
        let joined = graph
            .tasks
            .nodes
            .spawn(identity.clone(), abort.clone(), async move {
                let result = identity
                    .run(async {
                        scope.run(future, registration).await.unwrap_or_else(|_| {
                            Err(if operation == Operation::Reconfigure {
                                identity.interrupted("reconfiguration cancellation")
                            } else {
                                GraphError::Cancelled
                            })
                        })
                    })
                    .await;
                Completion {
                    index,
                    generation,
                    epoch,
                    operation,
                    result: Ok(result),
                }
            })?;
        #[cfg(feature = "test-support")]
        if let Some(operation) = recorded {
            crate::test_support::reconciliation::note(&graph.execution_scope, || {
                crate::test_support::reconciliation::Step::Launched {
                    component: graph.nodes[index].descriptor.id().clone(),
                    operation,
                }
            });
        }
        self.futures.push(
            async move {
                joined.await.unwrap_or_else(|error| Completion {
                    index,
                    generation,
                    epoch,
                    operation,
                    result: Ok(Err(error)),
                })
            }
            .boxed(),
        );
        if operation == Operation::Stop {
            self.stop_failed.remove(&index);
        }
        self.active.insert(
            index,
            Active {
                epoch,
                operation,
                abort,
                withdrawn,
                asked,
                settings,
                given: None,
                reply: None,
            },
        );
        if dispose_follows {
            self.dispose_after_stop.insert(index, retirement);
        }
        Ok(())
    }
}
