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

//! Running a node: admitted sources, input selection, work budgets and the node loop.

use super::*;

pub(super) fn event_time_selection(
    times: impl Iterator<Item = Option<chrono::DateTime<chrono::Utc>>>,
) -> usize {
    times
        .enumerate()
        .take_while(|(_, time)| time.is_some())
        .min_by_key(|(index, time)| (*time, *index))
        .map(|(index, _)| index)
        .unwrap_or(0)
}

pub(super) struct SourceRouting<'a> {
    pub(super) graph_id: &'a str,
    /// The producer's ordering rule for its own output positions.
    pub(super) positions: Option<&'a Arc<super::super::InputPositionPolicy>>,
    /// The producer's own port view, when it binds one.
    pub(super) view: Option<&'a port_progress::PortView>,
    /// The identities the graph stamps on outputs that carry no producer
    /// marker, by port.
    pub(super) stamps: &'a OutputStamps,
}

// Bound synchronous work per poll without adding periodic yields to nodes that
// already suspended for I/O. Nodes share their controller's Tokio task budget.
#[derive(Default)]
pub(super) struct NodeWorkBudget(pub(super) std::sync::atomic::AtomicU8);

impl NodeWorkBudget {
    pub(super) fn checkpoint(&self) -> Option<impl Future<Output = ()>> {
        let work = self.0.load(Ordering::Relaxed) + 1;
        if work < 64 {
            self.0.store(work, Ordering::Relaxed);
            return None;
        }
        self.0.store(0, Ordering::Relaxed);
        let mut yielded = false;
        Some(futures::future::poll_fn(move |cx| {
            if yielded {
                Poll::Ready(())
            } else {
                yielded = true;
                // Requeue this node, not the whole controller's Tokio task.
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }))
    }

    pub(super) async fn run<T>(&self, work: impl Future<Output = T>) -> T {
        futures::pin_mut!(work);
        futures::future::poll_fn(|cx| {
            let result = work.as_mut().poll(cx);
            if result.is_pending() {
                self.0.store(0, Ordering::Relaxed);
            }
            result
        })
        .await
    }
}

pub(super) async fn run_admitted_source(
    component: &NodeObject,
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    outputs: &[Outgoing],
    quiesce: &mut watch::Receiver<bool>,
    budget: &NodeWorkBudget,
    admission: Arc<super::super::SourceAdmission>,
) -> GraphResult<()> {
    if admission.component_id() != node.descriptor.id()
        || node
            .output_streams
            .get(admission.port())
            .is_some_and(|stream| stream != &admission.channel().definition().stream)
        || outputs.iter().any(|output| {
            output.port != *admission.port()
                || !output
                    .admission_channel
                    .as_ref()
                    .is_some_and(|channel| Arc::ptr_eq(channel, admission.channel()))
        })
    {
        return Err(emission_error(
            node,
            "source admission requires its actual outgoing QoS channel on every branch",
        ));
    }
    let mut lease = admission
        .bind()
        .map_err(|error| component_error(node, "bind admission", error.into()))?;
    loop {
        if let Some(yield_node) = budget.checkpoint() {
            yield_node.await;
        }
        check_descriptor(component, node)?;
        let mut pending = sequences.clone();
        let accepted = lease
            .process(
                quiesce,
                outputs.first().map(|output| output.queue_id.as_ref()),
                |envelope| {
                    validate_emissions(
                        node,
                        &mut pending,
                        &[OutputEnvelope {
                            execution_context: Default::default(),
                            port: admission.port().clone(),
                            envelope: envelope.clone(),
                        }],
                    )
                    .map_err(Into::into)
                },
            )
            .await
            .map_err(|error| component_error(node, "admit", error.into()))?;
        let Some(accepted) = accepted else {
            return Ok(());
        };
        if accepted {
            *sequences = pending;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_node(
    component: &mut NodeObject,
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    inputs: &mut [Incoming],
    outputs: &[Outgoing],
    quiesce: &mut watch::Receiver<bool>,
    routing: SourceRouting<'_>,
    budget: &NodeWorkBudget,
    reaction_batch: &mut Option<Box<reaction_batching::ReactionBatchState>>,
    input_progress: &mut Option<Box<input_progress::InputProgress>>,
    delivery: &reaction_delivery::ReactionDeliveryStatus,
    mut startup_work: Option<crate::graph::pipe::feedback::Work>,
    released_sends: &std::sync::atomic::AtomicBool,
) -> GraphResult<()> {
    let execution_scope =
        crate::observability::ExecutionScope::capture().with_context(ExecutionContext::default());
    validate_source_progress(component, routing.graph_id)?;
    if matches!(component, NodeObject::Reaction(_)) {
        // Every reaction retains its unacknowledged inputs on the instance lease,
        // so a failed delivery is retried in place across pause and resume.
        drop(startup_work.take());
        return Box::pin(reaction_batching::run(
            component,
            node,
            inputs,
            quiesce,
            budget,
            reaction_batch,
            input_progress,
            delivery,
        ))
        .await;
    }
    if matches!(component, NodeObject::BootstrapProvider(_)) {
        drop(startup_work.take());
        cancelled(quiesce).await;
        return Ok(());
    }
    if let NodeObject::Service(service) = component {
        tokio::select! {
            biased;
            _ = cancelled(quiesce) => {}
            result = observe(node, crate::observability::ObservedOperation::Run, execution_scope.context(), Default::default())?.run(service.run()) => return result.map_err(|error| component_error(node, "run service", error)),
        }
        return Ok(());
    }
    let wakeup = match &*component {
        NodeObject::ContinuousModel(model) => model.wakeup_source(),
        _ => None,
    };
    if inputs.is_empty() && !matches!(component, NodeObject::Source(_)) && wakeup.is_none() {
        drop(startup_work.take());
        cancelled(quiesce).await;
        return Ok(());
    }
    let mut receivers: FuturesUnordered<_> = inputs
        .iter_mut()
        .filter(|input| !input.exhausted)
        .map(receive)
        .collect();
    let mut ready: Vec<&mut Incoming> = Vec::new();
    if let NodeObject::Source(source) = component {
        if let Some(admission) = source.admission() {
            drop(startup_work.take());
            // Keep the opt-in journal future out of every fast node's state.
            return Box::pin(run_admitted_source(
                component, node, sequences, outputs, quiesce, budget, admission,
            ))
            .await;
        }
    }
    let activity = crate::graph::pipe::feedback::Activity::current();
    'processing: loop {
        if let Some(yield_node) = budget.checkpoint() {
            yield_node.await;
        }
        if *quiesce.borrow() {
            return Ok(());
        }
        let mut acknowledgement = None;
        let mut consumed = None;
        let mut handled_input = None;
        let mut scheduled_work = startup_work.take();
        let mut processing_scope = execution_scope.clone();
        let mut emissions = match component {
            NodeObject::Source(source) => {
                match tokio::select! {
                    biased;
                    _ = cancelled(quiesce) => return Ok(()),
                    result = observe(node, crate::observability::ObservedOperation::Next, execution_scope.context(), Default::default())?.run(source.next()) => result.map_err(|source| component_error(node, "next", source))?,
                } {
                    Some(output) => vec![output],
                    None => {
                        check_descriptor(component, node)?;
                        return Ok(());
                    }
                }
            }
            _ => 'input_work: {
                if let NodeObject::ContinuousModel(model) = component {
                    if model.has_pending_emissions() {
                        if scheduled_work.is_none() {
                            scheduled_work =
                                activity.as_ref().and_then(|activity| activity.enter(false));
                            if activity.is_some() && scheduled_work.is_none() {
                                cancelled(quiesce).await;
                                return Ok(());
                            }
                        }
                        break 'input_work process_model(
                            model.as_mut(),
                            node,
                            &mut processing_scope,
                            ModelCall::Continue,
                        )
                        .await?;
                    }
                }
                drop(scheduled_work.take());
                if ready.is_empty() {
                    let wait = async {
                        let wakeup = wakeup.as_ref().context("wakeup branch")?;
                        if let Some(activity) = &activity {
                            let (result, work) =
                                Box::pin(activity.poll_work(true, wakeup.wait())).await;
                            result.map(|()| Some(work))
                        } else {
                            wakeup.wait().await.map(|()| None)
                        }
                    };
                    let (scheduled, incoming) = tokio::select! {
                        biased;
                        _ = cancelled(quiesce) => return Ok(()),
                        result = async {
                        if let Some(wakeup) = &wakeup {
                        if receivers.is_empty() {
                            if !wakeup
                                .has_pending()
                                .await
                                .map_err(|source| component_error(node, "scheduled work", source))?
                            {
                                return Ok::<_, GraphError>((false, None));
                            }
                            scheduled_work = wait.await.map_err(|source| {
                                component_error(node, "scheduled wait", source)
                            })?;
                            Ok((true, None))
                        } else {
                            tokio::select! {
                                result = wait => {
                                    scheduled_work = result.map_err(|source| component_error(node, "scheduled wait", source))?;
                                    Ok((true, None))
                                }
                                incoming = receivers.next() => Ok((false, incoming)),
                            }
                        }
                    } else {
                        Ok((false, receivers.next().await))
                    }
                    } => result?,
                    };
                    if scheduled {
                        match component {
                            NodeObject::ContinuousModel(model) => {
                                break 'input_work process_model(
                                    model.as_mut(),
                                    node,
                                    &mut processing_scope,
                                    ModelCall::Wakeup,
                                )
                                .await?;
                            }
                            _ => return Err(topology(
                                "a component other than a continuous model received scheduled work",
                            )),
                        }
                    }
                    let Some((incoming, delivery)) = incoming else {
                        return Ok(());
                    };
                    delivery.map_err(|source| GraphError::Pipe {
                        edge: incoming.edge,
                        source,
                    })?;
                    if incoming.pending.is_none() {
                        continue 'processing;
                    }
                    ready.push(incoming);
                }
                if node.input_merge == InputMergePolicy::EventTimeAcrossStreams {
                    while let Some(Some((incoming, delivery))) = receivers.next().now_or_never() {
                        delivery.map_err(|source| GraphError::Pipe {
                            edge: incoming.edge,
                            source,
                        })?;
                        if incoming.pending.is_some() {
                            ready.push(incoming);
                        }
                    }
                }
                let chosen = if node.input_merge == InputMergePolicy::EventTimeAcrossStreams {
                    event_time_selection(ready.iter().map(|incoming| {
                        // INVARIANT: a chosen input holds a pending delivery, only queries and
                        // continuous models receive input, and a source run emits at least one output.
                        #[allow(clippy::expect_used)]
                        incoming
                            .pending
                            .as_ref()
                            .expect("ready delivery")
                            .delivery
                            .envelope()
                            .system()
                            .timestamp()
                    }))
                } else {
                    0
                };
                let incoming = ready.remove(chosen);
                // INVARIANT: a chosen input holds a pending delivery, only queries and
                // continuous models receive input, and a source run emits at least one output.
                #[allow(clippy::expect_used)]
                let PendingInput { delivery, work } =
                    incoming.pending.take().expect("ready delivery");
                let (envelope, execution_context, completion) = delivery.into_parts();
                processing_scope = execution_scope.with_context(execution_context.clone());
                if completion.is_some() != incoming.acknowledgement_required {
                    return Err(topology(
                        "pipe delivery acknowledgement differs from its negotiated capability",
                    ));
                }
                let port = node
                    .descriptor
                    .ports()
                    .iter()
                    .find(|port| port.id() == &incoming.port)
                    .ok_or_else(|| topology("delivery targets an undeclared input port"))?;
                validate_schema(port.schema(), envelope.changes().schema())?;
                if completion.is_some() && node.completion == Some(ReactionCompletion::Accepted) {
                    return Err(topology(
                        "acceptance-only reaction cannot acknowledge completed handling",
                    ));
                }
                acknowledgement = completion.map(|completion| {
                    (
                        incoming.edge,
                        incoming.queue_id.clone(),
                        incoming.port.clone(),
                        completion,
                    )
                });
                consumed = Some(work);
                let input = InputEnvelope {
                    execution_context,
                    port: incoming.port.clone(),
                    envelope,
                };
                let producer = incoming.producer;
                // At most one pending receive per edge, no forwarding tasks or hidden queues.
                receivers.push(receive(incoming));
                if let Some(progress) = input_progress {
                    let prepared =
                        progress
                            .prepare(&input.envelope, producer)
                            .map_err(|source| {
                                component_error(node, "prepare input progress", source)
                            })?;
                    let duplicate = prepared.duplicate;
                    handled_input = Some(prepared);
                    if duplicate {
                        break 'input_work Vec::new();
                    }
                }
                match component {
                    NodeObject::ContinuousModel(model) => {
                        if model.observes_input(&input) {
                            let observation =
                                crate::observability::ComponentObservations::current_or_disabled()
                                    .begin_untraced(
                                        crate::observability::ObservedOperation::Transform,
                                        &input.execution_context,
                                        crate::observability::OperationFields {
                                            input_port: Some(input.port.as_str()),
                                            input_count: Some(1),
                                            change_count: Some(
                                                input.envelope.changes().operations().len(),
                                            ),
                                            completion: Some("transformed"),
                                            ..Default::default()
                                        },
                                    )
                                    .map_err(|error| {
                                        component_error(node, "observe callback", error.into())
                                    })?;
                            let outputs = observation
                                .run(model.transform(input))
                                .await
                                .map_err(|source| component_error(node, "transform", source))?;
                            processing_scope = execution_scope.with_context(
                                model.processing_context().ok_or_else(|| {
                                    topology("an observation-owning continuous model must supply its processing context")
                                })?,
                            );
                            outputs
                        } else {
                            let observation = observe(
                                node,
                                crate::observability::ObservedOperation::Transform,
                                &input.execution_context,
                                crate::observability::OperationFields {
                                    input_port: Some(input.port.as_str()),
                                    input_count: Some(1),
                                    change_count: Some(input.envelope.changes().operations().len()),
                                    completion: Some("transformed"),
                                    ..Default::default()
                                },
                            )?;
                            processing_scope =
                                execution_scope.with_context(observation.context().clone());
                            observation
                                .run_outputs(model.transform(input))
                                .await
                                .map_err(|source| component_error(node, "transform", source))?
                        }
                    }
                    // INVARIANT: a chosen input holds a pending delivery, only queries and
                    // continuous models receive input, and a source run emits at least one output.
                    #[allow(clippy::unreachable)]
                    NodeObject::Source(_)
                    | NodeObject::Reaction(_)
                    | NodeObject::Service(_)
                    | NodeObject::BootstrapProvider(_) => unreachable!(),
                    NodeObject::Deferred { .. } | NodeObject::Unresolved(_) => {
                        return Err(topology("cannot process an unconstructed component"))
                    }
                }
            }
        };
        loop {
            if handled_input.as_ref().is_some_and(|input| input.duplicate) {
                break;
            }
            check_descriptor(component, node)?;
            if matches!(component, NodeObject::Source(_)) {
                // INVARIANT: a chosen input holds a pending delivery, only queries and
                // continuous models receive input, and a source run emits at least one output.
                #[allow(clippy::expect_used)]
                let emission = emissions.first().expect("source output");
                let parent = crate::observability::ComponentObservations::current_or_disabled()
                    .telemetry()
                    .source_timing(&emission.execution_context, &emission.envelope);
                let publication = observe(
                    node,
                    crate::observability::ObservedOperation::Publish,
                    &parent,
                    crate::observability::OperationFields {
                        output_port: Some(emission.port.as_str()),
                        output_count: Some(1),
                        change_count: Some(emission.envelope.changes().operations().len()),
                        publication_mode: Some("polled"),
                        ..Default::default()
                    },
                )?;
                let context = publication.context().clone();
                // A stop abandons a send that a subscriber which is not
                // processing, or not reading (a stalled observer), cannot
                // accept; the emission stays unconfirmed and is published
                // again at the next start (drain.rs release_blocked_sends).
                tokio::select! {
                    biased;
                    result = publication.run(forward_emissions(
                        node,
                        sequences,
                        &emissions,
                        outputs,
                        budget,
                        Some(&context),
                        routing.positions,
                        routing.view,
                        routing.stamps,
                    )) => drop(result?),
                    _ = sends_released(quiesce, released_sends) => return Ok(()),
                }
                crate::observability::ComponentObservations::current_or_disabled()
                    .dispatched(false);
            } else {
                let fanned = mark_relay_fanout(node, &emissions)?;
                let forwarded = fanned.as_deref().unwrap_or(&emissions);
                let handling = tokio::select! {
                    biased;
                    result = forward_emissions(node, sequences, forwarded, outputs, budget, None, routing.positions, routing.view, routing.stamps) => result?,
                    _ = sends_released(quiesce, released_sends) => return Ok(()),
                };
                // A continuous model's replay sends an unconfirmed output
                // again after a restart. An exactly-once reaction behind a
                // volatile pipe keeps nothing the graph can replay, so the
                // output is confirmed only once that reaction has handled
                // it; a stop abandons the wait like a blocked send.
                if !handling.is_empty() {
                    tokio::select! {
                        biased;
                        () = handled(&handling) => {}
                        _ = sends_released(quiesce, released_sends) => return Ok(()),
                    }
                }
            }
            if let NodeObject::ContinuousModel(model) = component {
                observe(
                    node,
                    crate::observability::ObservedOperation::Confirm,
                    processing_scope.context(),
                    crate::observability::OperationFields {
                        output_count: Some(emissions.len()),
                        ..Default::default()
                    },
                )?
                .run(model.delivery_completed(&emissions))
                .await
                .map_err(|source| component_error(node, "complete delivery", source))?;
            }
            let continuation = match component {
                NodeObject::ContinuousModel(model) if model.has_pending_emissions() => {
                    if let Some(yield_node) = budget.checkpoint() {
                        yield_node.await;
                    }
                    Some(
                        process_model(
                            model.as_mut(),
                            node,
                            &mut processing_scope,
                            ModelCall::Continue,
                        )
                        .await?,
                    )
                }
                _ => None,
            };
            match continuation {
                Some(next) => emissions = next,
                None => break,
            }
        }
        if let (Some(progress), Some(input)) = (input_progress.as_mut(), handled_input) {
            progress.confirm([*input]);
        }
        if let Some((edge, queue_id, input_port, acknowledgement)) = acknowledgement {
            observe(
                node,
                crate::observability::ObservedOperation::Acknowledge,
                processing_scope.context(),
                crate::observability::OperationFields {
                    queue_id: Some(&queue_id),
                    input_port: Some(input_port.as_str()),
                    handling_outcome: Some("handled"),
                    ..Default::default()
                },
            )?
            .run(acknowledgement.complete(super::super::HandlingOutcome::Handled))
            .await
            .map_err(|source| GraphError::Pipe { edge, source })?;
        }
        drop(consumed);
        drop(scheduled_work);
        processing_scope = processing_scope
            .with_context(processing_scope.context().clone().without_handled_branch());
    }
}
