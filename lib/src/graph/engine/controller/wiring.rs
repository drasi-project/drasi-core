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

//! Constructing and installing the pipes of graph edges.

use super::*;

pub(super) struct ProvidedBinding {
    pub(super) control: Option<Arc<dyn crate::graph::PipeControl>>,
    pub(super) outgoing: Option<Outgoing>,
    pub(super) incoming: Option<Incoming>,
}

impl Drop for ProvidedBinding {
    fn drop(&mut self) {
        if let Some(control) = &self.control {
            control.cancel();
        }
    }
}

pub(super) fn construct_pipe(
    graph: &Graph,
    index: usize,
    edge: &EdgeSnapshot,
) -> GraphResult<BoxFuture<'static, GraphResult<ProvidedBinding>>> {
    let provider = graph.providers[&index].clone();
    let resources = graph.resource_handles.clone();
    let edge = edge.clone();
    let telemetry = graph.observability.telemetry.clone();
    let producer = crate::graph::ProducerBoundary::of(
        &graph.nodes[graph.ids[&edge.definition.from.component]],
    );
    let identity = super::super::execution::GraphIdentity {
        graph: graph.snapshot.id.clone(),
        run_epoch: graph.observed().run_epoch,
        phase: FailurePhase::Binding,
    };
    let (abort, registration) = AbortHandle::new_pair();
    let joined = graph
        .tasks
        .pipes
        .spawn(identity.clone(), abort, async move {
            identity
                .run(async move {
                    Abortable::new(
                        async move {
                            provider.subscribe(&resources).await.map_err(|source| {
                                GraphError::Pipe {
                                    edge: index,
                                    source,
                                }
                            })?;
                            let mut provided =
                                provider
                                    .create_with_resources(&resources)
                                    .map_err(|source| GraphError::Pipe {
                                        edge: index,
                                        source,
                                    })?;
                            let mut controls =
                                PipeGuard(BTreeMap::from([(index, provided.control.clone())]));
                            if provided.pipe.capabilities() != &edge.capabilities {
                                return Err(topology(
                                    "created pipe differs from preflight capabilities",
                                ));
                            }
                            let queue_id: Arc<str> = match &edge.pipe {
                                super::super::DesiredPipe::Ranked(config) => {
                                    format!("resource:{}", config.queue).into()
                                }
                                super::super::DesiredPipe::Qos(config) => {
                                    format!("resource:{}", config.resource).into()
                                }
                                super::super::DesiredPipe::Retained(config) => {
                                    format!("resource:{}", config.resource).into()
                                }
                                _ => format!(
                                    "edge:{}:{}:{}:{}:{}:{}:{}:{}",
                                    edge.definition.from.component.as_str().len(),
                                    edge.definition.from.component,
                                    edge.definition.from.port.as_str().len(),
                                    edge.definition.from.port,
                                    edge.definition.to.component.as_str().len(),
                                    edge.definition.to.component,
                                    edge.definition.to.port.as_str().len(),
                                    edge.definition.to.port
                                )
                                .into(),
                            };
                            if let Some(observations) = provided.control.observations() {
                                let binding =
                                    observations.bind(&telemetry, &queue_id).map_err(|error| {
                                        GraphError::Pipe {
                                            edge: index,
                                            source: crate::graph::PipeError::Backend(error.into()),
                                        }
                                    })?;
                                let edge_info = telemetry.queue_edge_info(
                                    &queue_id,
                                    edge.definition.from.component.as_str(),
                                    edge.definition.to.component.as_str(),
                                );
                                provided.control = crate::graph::pipe::bounded::observed_control(
                                    provided.control,
                                    binding,
                                    edge_info,
                                );
                                controls.0.insert(index, provided.control.clone());
                            }
                            let receiver = provided.pipe.take_receiver().map_err(|source| {
                                GraphError::Pipe {
                                    edge: index,
                                    source,
                                }
                            })?;
                            let progress = Arc::new(super::super::FlowProgress::default());
                            // Volatile pipes hold nothing for a stopped
                            // subscriber, so only they are switched.
                            let delivery = matches!(
                                edge.pipe,
                                super::super::DesiredPipe::Bounded { .. }
                                    | super::super::DesiredPipe::ByteBounded(_)
                                    | super::super::DesiredPipe::Broadcast { .. }
                                    | super::super::DesiredPipe::Ranked(_)
                            )
                            .then(|| Arc::new(super::super::edge_delivery::EdgeDelivery::new()));
                            let outgoing =
                                Outgoing {
                                    journal: None,
                                    delivery: delivery.clone(),
                                    queue_id: queue_id.clone(),
                                    edge: index,
                                    port: edge.definition.from.port.clone(),
                                    sender: provided.pipe.sender(),
                                    progress: progress.clone(),
                                    multicast: provider
                                        .multicast_subscription()
                                        .map(|(group, _)| group),
                                    admission_channel: super::super::admission_channel(
                                        provider.as_ref(),
                                        &resources,
                                    )?,
                                    destination: super::super::output_destination(
                                        &edge.definition,
                                        &edge.pipe,
                                        &resources,
                                    )
                                    .map_err(|error| GraphError::Pipe {
                                        edge: index,
                                        source: crate::graph::PipeError::Backend(error),
                                    })?,
                                };
                            let incoming = Incoming {
                                edge: index,
                                queue_id,
                                producer,
                                port: edge.definition.to.port.clone(),
                                receiver,
                                acknowledgement_required: edge.capabilities.supported().contains(
                                    &crate::graph::PipeCapability::ExplicitAcknowledgement,
                                ),
                                pending: None,
                                exhausted: false,
                                progress,
                                delivery,
                            };
                            drop(provided);
                            Ok(ProvidedBinding {
                                control: controls.0.remove(&index),
                                outgoing: Some(outgoing),
                                incoming: Some(incoming),
                            })
                        },
                        registration,
                    )
                    .await
                    .unwrap_or(Err(GraphError::Cancelled))
                })
                .await
        })?;
    Ok(async move { joined.await? }.boxed())
}

/// Whether the producer of `edge` confirms each output only once the
/// subscriber has handled it: a continuous model whose output provides
/// `replay`, which sends an unconfirmed output again after a restart, into
/// a `Handled` reaction's exactly-once input, over a lossless volatile pipe.
/// The producer's replay then covers what the reaction had not completed
/// when its process stopped; a durable pipe keeps that itself.
fn confirms_on_handling(graph: &Graph, edge: &EdgeSnapshot) -> GraphResult<bool> {
    let producer = graph.ids[&edge.definition.from.component];
    let subscriber = graph.ids[&edge.definition.to.component];
    let lossless = match &edge.pipe {
        super::super::DesiredPipe::Bounded { .. } | super::super::DesiredPipe::ByteBounded(_) => {
            true
        }
        super::super::DesiredPipe::Ranked(pipe) => !pipe.drop_when_full,
        _ => false,
    };
    if !lossless
        || graph.nodes[producer].role != crate::graph::ComponentRole::ContinuousModel
        || graph.nodes[subscriber].role != crate::graph::ComponentRole::Reaction
        || graph.nodes[subscriber].completion != Some(crate::graph::ReactionCompletion::Handled)
    {
        return Ok(false);
    }
    let replays = graph.components[producer]
        .declaration()?
        .is_some_and(|declaration| {
            declaration.claims().provides(
                drasi_contracts::Capability::Replay,
                &drasi_contracts::Site::Output(edge.definition.from.port.clone()),
            )
        });
    let exactly_once = graph.components[subscriber]
        .declaration()?
        .is_some_and(|declaration| {
            declaration
                .claims()
                .input_guarantee(&edge.definition.to.port)
                == Some(drasi_contracts::DeliveryGuarantee::ExactlyOnce)
        });
    Ok(replays && exactly_once)
}

pub(super) fn install_pipe(
    graph: &Graph,
    controls: &mut PipeGuard,
    index: usize,
    edge: &EdgeSnapshot,
    mut provided: ProvidedBinding,
) -> GraphResult<()> {
    let from = &graph.components[graph.ids[&edge.definition.from.component]];
    let to = &graph.components[graph.ids[&edge.definition.to.component]];
    if let Some(cause) = from.damage().or_else(|| to.damage()) {
        return Err(GraphError::Reported { cause });
    }
    let (lane, capture_live) = match (from.description()?, to.description()?) {
        (Some(producer), Some(subscriber)) => {
            let lane =
                super::super::state_lane::StateLane::resolve(graph, edge, &producer, &subscriber)?;
            let id = &edge.definition.to.component;
            let capture = !graph.snapshot.is_bootstrap_relationship(&edge.definition)
                && (lane.is_some()
                    || subscriber.local_seed
                    || super::super::state_lane::StateLane::has_seed(&graph.snapshot, id)
                    || graph
                        .snapshot
                        .specifications
                        .get(id)
                        .is_some_and(|spec| spec.dependencies.contains_key("bootstrap"))
                    || graph.snapshot.edges.iter().any(|other| {
                        &other.definition.to.component == id
                            && other
                                .policy
                                .initial_state
                                .or(subscriber.upstream_initial_state)
                                != Some(false)
                            && (other.policy.initial_state == Some(true)
                                || super::super::state_lane::StateLane::for_edge(
                                    &graph.snapshot,
                                    other,
                                )
                                .is_some())
                    }));
            (lane, capture)
        }
        _ => return Err(topology("cannot bind an unconstructed endpoint")),
    };
    let confirms_on_handling = confirms_on_handling(graph, edge)?;
    let mut from = from.take()?;
    let mut to = to.take()?;
    // INVARIANT: owned pipe control; owned pipe output; owned pipe input
    #[allow(clippy::expect_used)]
    let mut control = provided.control.take().expect("owned pipe control");
    // INVARIANT: owned pipe control; owned pipe output; owned pipe input
    #[allow(clippy::expect_used)]
    let mut outgoing = provided.outgoing.take().expect("owned pipe output");
    // INVARIANT: owned pipe control; owned pipe output; owned pipe input
    #[allow(clippy::expect_used)]
    let mut incoming = provided.incoming.take().expect("owned pipe input");
    if capture_live
        && outgoing.destination.is_none()
        && outgoing.multicast.is_none()
        && !incoming.acknowledgement_required
        && (matches!(
            edge.pipe,
            super::super::DesiredPipe::Bounded { .. } | super::super::DesiredPipe::ByteBounded(_)
        ) || matches!(&edge.pipe, super::super::DesiredPipe::Ranked(pipe) if !pipe.drop_when_full))
    {
        let window = to
            .bootstrap
            .window_for(index, edge.policy.bootstrap_window, control);
        (outgoing.sender, incoming.receiver) = window.endpoints(outgoing.sender, incoming.receiver);
        control = window;
    }
    // A subscriber this change rebuilds, or recreates while it keeps no state
    // of its own, takes a new starting state, so its producer's rebuild
    // strands nothing it holds (7.3). So does one that keeps nothing durable
    // (no state of its own, no committed or replay progress, no delivery
    // ledger, no atomic processing): it reads a new starting state at each
    // start, and this constructed object has not read one from the producer.
    // Rebuilding such a reader gives it a new one, so a reset it holds back
    // waits for reconciliation to rebuild it.
    let keeps_state = graph
        .snapshot
        .specifications
        .get(&edge.definition.to.component)
        .and_then(|specification| graph.factories.get(&specification.implementation))
        .is_some_and(|factory| factory.supports_state_reconstruction());
    let rebuilt = to.pending_update.as_ref().is_some_and(|update| {
        update.plan.mode == crate::graph::ComponentUpdateMode::Recreate
            && (update.plan.data != crate::graph::ComponentUpdateData::Preserve || !keeps_state)
    });
    let rebuildable = !keeps_state && {
        let contract = to.slot.recovery_contract()?;
        contract.committed_progress.is_none()
            && contract.replay_progress.is_none()
            && contract.delivery.is_none()
            && !matches!(
                contract.processing,
                crate::graph::ProcessingRecovery::Atomic(_)
            )
    };
    let awaiting =
        rebuilt || rebuildable && !to.bootstrap.has_read_from(&edge.definition.from.component);
    if let Some(lane) = lane {
        control = lane.bind(index, &from.bootstrap, &to.bootstrap, control, awaiting)?;
        if rebuildable {
            from.bootstrap.mark_rebuildable(index);
        }
    }
    controls.0.insert(index, control);
    #[cfg(feature = "test-support")]
    crate::test_support::reconciliation::note(&graph.execution_scope, || {
        crate::test_support::reconciliation::Step::Bound(edge.definition.clone())
    });
    if confirms_on_handling && outgoing.delivery.is_some() && outgoing.multicast.is_none() {
        outgoing.progress.confirm_on_handling();
    }
    if let Some(delivery) = &outgoing.delivery {
        let contract = to.slot.recovery_contract()?;
        delivery.bind_subscriber(
            contract
                .committed_progress
                .or(contract.volatile_input_progress),
        );
    }
    let bootstrap = graph.nodes[graph.ids[&edge.definition.from.component]]
        .descriptor
        .ports()
        .iter()
        .any(|port| {
            port.id() == &edge.definition.from.port
                && port.kind() == crate::graph::PortKind::Bootstrap
        });
    if bootstrap {
        from.bootstrap.bind_session_pipe(
            &to.bootstrap,
            index,
            crate::graph::BootstrapOutputEdge {
                output_port: edge.definition.from.port.clone(),
                subscriber: edge.definition.to.component.clone(),
                input_port: edge.definition.to.port.clone(),
            },
            crate::graph::BootstrapInputEdge {
                producer: crate::graph::OutputEndpoint {
                    component: edge.definition.from.component.clone(),
                    port: edge.definition.from.port.clone(),
                },
                input_port: edge.definition.to.port.clone(),
                local: graph.nodes[graph.ids[&edge.definition.from.component]].role
                    == drasi_contracts::ComponentRole::BootstrapProvider,
            },
            (outgoing.sender, incoming.receiver),
            None,
            awaiting,
        );
        if rebuildable {
            from.bootstrap.mark_rebuildable(index);
        }
        return Ok(());
    }
    super::super::position_binding::bind_edge(graph, &edge.definition)?;
    if let Some(delivery) = &outgoing.delivery {
        delivery.bind_route(super::super::position_binding::relay_route(
            graph,
            &edge.definition,
        )?);
        graph.install_edge_delivery(
            index,
            &edge.definition.to.component,
            &edge.definition.from.component,
            delivery.clone(),
        );
    }
    graph.refresh_port_views()?;
    if matches!(
        edge.pipe,
        super::super::DesiredPipe::Qos(_) | super::super::DesiredPipe::Retained(_)
    ) {
        outgoing.journal = graph.port_journal(&edge.definition.from.component, index);
    }
    from.outputs.push(outgoing);
    to.inputs.push(incoming);
    Ok(())
}
