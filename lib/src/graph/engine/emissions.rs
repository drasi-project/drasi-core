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

//! Continuous model calls and the validation and forwarding of emissions.

use super::*;

pub(super) enum ModelCall {
    Continue,
    Wakeup,
}

// INVARIANT: a `Wakeup` call takes the branch above and never reaches the
// inner match.
#[allow(clippy::unreachable)]
pub(super) async fn process_model(
    model: &mut dyn super::super::ContinuousModel,
    node: &NodeSnapshot,
    scope: &mut crate::observability::ExecutionScope,
    call: ModelCall,
) -> GraphResult<Vec<OutputEnvelope>> {
    let owns_observation = model.processing_context().is_some();
    let observation = if matches!(&call, ModelCall::Wakeup) {
        None
    } else {
        let (operation, parent, fields) = match &call {
            ModelCall::Continue => (
                crate::observability::ObservedOperation::Continue,
                scope.context(),
                crate::observability::OperationFields {
                    input_count: Some(0),
                    ..Default::default()
                },
            ),
            ModelCall::Wakeup => unreachable!(),
        };
        Some(if owns_observation {
            crate::observability::ComponentObservations::current_or_disabled()
                .begin_untraced(operation, parent, fields)
                .map_err(|error| component_error(node, "observe callback", error.into()))?
        } else {
            observe(node, operation, parent, fields)?
        })
    };
    if let Some(observation) = &observation {
        *scope = scope.with_context(observation.context().clone());
    }
    let future = async {
        match call {
            ModelCall::Continue => model.continue_transform().await,
            ModelCall::Wakeup => model.on_wakeup().await,
        }
    };
    let result = match observation {
        Some(observation) if owns_observation => observation.run(future).await,
        Some(observation) => observation.run_outputs(future).await,
        None => scope.scope(future).await,
    };
    if owns_observation {
        if let Some(context) = model.processing_context() {
            *scope = scope.with_context(context);
        }
    }
    result.map_err(|source| component_error(node, "processing", source))
}

pub(super) fn observe(
    node: &NodeSnapshot,
    operation: crate::observability::ObservedOperation,
    parent: &ExecutionContext,
    fields: crate::observability::OperationFields<'_>,
) -> GraphResult<crate::observability::OperationObservation> {
    crate::observability::ComponentObservations::current_or_disabled()
        .begin(operation, parent, fields)
        .map_err(|error| component_error(node, "observe operation", error.into()))
}

/// A send on an edge whose producer confirms its output only once the
/// subscriber has handled it ([`FlowProgress::confirm_on_handling`]).
pub(super) struct HandlingTicket {
    progress: Arc<FlowProgress>,
    delivery: Arc<edge_delivery::EdgeDelivery>,
    ticket: u64,
}

/// Completes once each subscriber has handled what it was sent, or will
/// handle nothing more of it (its edge is off or removed).
pub(super) async fn handled(tickets: &[HandlingTicket]) {
    for sent in tickets {
        tokio::select! {
            biased;
            () = sent.progress.handled(sent.ticket) => {}
            () = sent.delivery.released() => {}
        }
    }
}

/// Validates and sends `emissions` on their output edges. Returns the sends
/// whose handling the producer waits for before it confirms them.
#[allow(clippy::too_many_arguments)]
pub(super) async fn forward_emissions(
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    emissions: &[OutputEnvelope],
    outputs: &[Outgoing],
    budget: &NodeWorkBudget,
    publication_context: Option<&ExecutionContext>,
    positions: Option<&Arc<super::super::InputPositionPolicy>>,
    view: Option<&port_progress::PortView>,
    stamps: &OutputStamps,
) -> GraphResult<Vec<HandlingTicket>> {
    let owner = crate::observability::ComponentObservations::current_or_disabled();
    validate_emissions(node, sequences, emissions).inspect_err(|_| {
        if publication_context.is_none() {
            owner.failed(crate::observability::ObservedOperation::Transform);
        }
    })?;
    // Boxed, so a producer without a port view keeps a small node future.
    if let Some(view) = view {
        Box::pin(view.admit(&node.output_streams, emissions))
            .await
            .map_err(|error| {
                emission_error(node, drasi_contracts::ErrorChain(&error).to_string())
            })?;
    }
    let stamped = stamp_emissions(node, emissions, stamps)?;
    let emissions = stamped.as_deref().unwrap_or(emissions);
    owner.outputs(emissions.len());
    let mut handling = Vec::new();
    let mut first_branch = true;
    for emission in emissions {
        let context = owner.telemetry().output_timing(
            publication_context.unwrap_or(&emission.execution_context),
            &emission.envelope,
        );
        let mut multicast = BTreeSet::new();
        let mut accepted_branches = 0;
        for output in outputs.iter().filter(|output| output.port == emission.port) {
            if first_branch {
                first_branch = false;
            } else if let Some(yield_node) = budget.checkpoint() {
                yield_node.await;
            }
            if output
                .multicast
                .as_ref()
                .is_some_and(|group| !multicast.insert(group.clone()))
            {
                continue;
            }
            // A switched-off edge and a repeated position are skipped like a
            // gapped window: they are neither accepted nor a failure.
            let (envelope, start) = match &output.delivery {
                None => (None, false),
                Some(delivery) => match delivery.admit(positions, &emission.envelope) {
                    edge_delivery::Admission::Skip => continue,
                    edge_delivery::Admission::Send { marker, start } => (
                        marker
                            .map(|marker| edge_delivery::mark(&emission.envelope, marker))
                            .transpose()
                            .map_err(|error| {
                                emission_error(
                                    node,
                                    format!(
                                        "start marker: {chain_error}",
                                        chain_error = drasi_contracts::ErrorChain(&error)
                                    ),
                                )
                            })?,
                        start,
                    ),
                },
            };
            let observation = observe(
                node,
                crate::observability::ObservedOperation::Send,
                &context,
                crate::observability::OperationFields {
                    output_port: Some(emission.port.as_str()),
                    queue_id: Some(&output.queue_id),
                    ..Default::default()
                },
            )?;
            let send = observation.run_send(output.sender.send_message(EnvelopeMessage::new(
                envelope.unwrap_or_else(|| emission.envelope.clone()),
                context.clone(),
            )));
            let result = match &output.delivery {
                Some(delivery) => tokio::select! {
                    biased;
                    result = send => result,
                    () = delivery.off() => {
                        delivery.interrupted(positions, &emission.envelope);
                        continue;
                    }
                },
                None => send.await,
            };
            // A volatile new subscriber that lost its suffix has a failed
            // activation, not an acceptance receipt. It must not stop siblings.
            if matches!(&result, Err(failure) if matches!(&failure.error, PipeError::Backend(error)
                if error.is::<crate::graph::bootstrap::window::WindowGap>()))
            {
                continue;
            }
            result
                .inspect_err(|_| {
                    if publication_context.is_none() {
                        owner.failed(crate::observability::ObservedOperation::Acknowledge);
                    }
                })
                .map_err(|source| GraphError::Forward {
                    edge: output.edge,
                    accepted_branches,
                    source: Box::new(source),
                })?;
            if let Some(delivery) = &output.delivery {
                delivery.delivered(positions, &emission.envelope, start);
                if let Some(ticket) = output.progress.sent() {
                    handling.push(HandlingTicket {
                        progress: output.progress.clone(),
                        delivery: delivery.clone(),
                        ticket,
                    });
                }
            }
            if let Some(journal) = &output.journal {
                journal.stored(&emission.envelope);
            }
            accepted_branches += match &output.multicast {
                Some(group) => outputs
                    .iter()
                    .filter(|branch| {
                        branch.port == emission.port && branch.multicast.as_ref() == Some(group)
                    })
                    .count(),
                None => 1,
            };
        }
    }
    Ok(handling)
}

/// Mark each change a relay derived from one input after the first on the
/// same port ([`crate::graph::recovery::source_progress::RELAY_FANOUT`]). Only the first keeps
/// the input's place on its producer's path; the others are numbered by the
/// relay, so a subscriber does not take them for repeats. `None` when there
/// is nothing to mark.
pub(super) fn mark_relay_fanout(
    node: &NodeSnapshot,
    emissions: &[OutputEnvelope],
) -> GraphResult<Option<Vec<OutputEnvelope>>> {
    if emissions.len() < 2
        || node.role != ComponentRole::ContinuousModel
        || super::super::ProducerBoundary::of(node) != super::super::ProducerBoundary::Relay
    {
        return Ok(None);
    }
    let mut first = std::collections::HashSet::new();
    let mut marked: Option<Vec<OutputEnvelope>> = None;
    for (index, emission) in emissions.iter().enumerate() {
        let Some(parent) = emission.envelope.lineage() else {
            continue;
        };
        if first.insert((&emission.port, parent.envelope_id())) {
            continue;
        }
        let entry = super::super::ContextEntry::try_new(
            node.descriptor.id().clone(),
            crate::graph::recovery::source_progress::RELAY_FANOUT,
            super::super::ContextValue::String(emission.envelope.system().stream().as_str().into()),
        )
        .map_err(|error| emission_error(node, error.to_string()))?;
        let output = &mut marked.get_or_insert_with(|| emissions.to_vec())[index];
        output.envelope = output
            .envelope
            .append_context(entry)
            .map_err(|error| emission_error(node, error.to_string()))?;
    }
    Ok(marked)
}

/// The producer identity the graph stamps, by output port, on each output
/// that carries no producer marker of its own.
pub(super) type OutputStamps = BTreeMap<PortId, crate::graph::GraphProducerIdentity>;

/// The identities the graph stamps on a component object's outputs, one per
/// output port: every output carries its producer's position, the
/// incarnation the graph assigned that port's numbering and the output's
/// sequence. A relay or derived output is its own producer. The stamp is
/// durable when the graph keeps the output's incarnation
/// ([`OutputDurability::KeptByGraph`], [`super::assign_output_incarnations`]).
pub(super) fn output_stamps(
    node: &NodeSnapshot,
    declaration: Option<&drasi_contracts::InstanceDeclaration>,
    incarnations: &BTreeMap<PortId, u64>,
    scope: &str,
    graph_id: &str,
) -> GraphResult<OutputStamps> {
    let mut stamps = OutputStamps::new();
    for (port, stream) in &node.output_streams {
        let incarnation = incarnations.get(port).ok_or_else(|| {
            emission_error(
                node,
                format!("output {port} has no incarnation assigned by the graph"),
            )
        })?;
        let identity = crate::graph::GraphProducerIdentity::new(
            scope.to_owned(),
            graph_id.to_owned(),
            node.descriptor.id().clone(),
            stream.clone(),
            *incarnation,
            output_durability(node, declaration, port)? == OutputDurability::KeptByGraph,
        )
        .map_err(|error| emission_error(node, drasi_contracts::ErrorChain(&error).to_string()))?;
        stamps.insert(port.clone(), identity);
    }
    Ok(stamps)
}

/// How an output's incarnation is kept across a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputDurability {
    /// Nothing keeps it: each component object begins a new numbering.
    Volatile,
    /// The graph keeps it with the producer's persistent progress (its port
    /// view's store): a restartable output the graph marks.
    KeptByGraph,
    /// The producer keeps it with its own durable data
    /// (`outputIdentity(durable)`) and marks its outputs.
    KeptByProducer,
}

/// How output `port`'s incarnation is kept. Only a producer that claims
/// `persistence` keeps one: with it, `outputIdentity(durable)` means the
/// producer keeps its identity with its data, and `restartableOutput` alone
/// that the graph keeps it with the producer's persistent progress. A
/// durable identity claimed without `persistence` has nowhere to be kept: it
/// is a declaration error.
pub(super) fn output_durability(
    node: &NodeSnapshot,
    declaration: Option<&drasi_contracts::InstanceDeclaration>,
    port: &PortId,
) -> GraphResult<OutputDurability> {
    let Some(claims) = declaration.map(drasi_contracts::InstanceDeclaration::claims) else {
        return Ok(OutputDurability::Volatile);
    };
    let site = drasi_contracts::Site::Output(port.clone());
    let own = claims.output_identity(port) == Some(drasi_contracts::IdentityGrade::Durable);
    let persistent = claims.provides(
        drasi_contracts::Capability::Persistence,
        &drasi_contracts::Site::Component,
    );
    if own && !persistent {
        return Err(emission_error(
            node,
            format!(
                concat!(
                    "output {} claims outputIdentity(durable) but its component claims no ",
                    "persistence: it has nowhere to keep the incarnation of its numbering"
                ),
                port
            ),
        ));
    }
    Ok(
        if !persistent || !claims.provides(drasi_contracts::Capability::RestartableOutput, &site) {
            OutputDurability::Volatile
        } else if own {
            OutputDurability::KeptByProducer
        } else {
            OutputDurability::KeptByGraph
        },
    )
}

/// `emissions` with the graph's stamp on each output its producer did not
/// mark, or `None` when every one carries its producer's own marker.
fn stamp_emissions(
    node: &NodeSnapshot,
    emissions: &[OutputEnvelope],
    stamps: &OutputStamps,
) -> GraphResult<Option<Vec<OutputEnvelope>>> {
    let mut stamped: Option<Vec<OutputEnvelope>> = None;
    for (index, emission) in emissions.iter().enumerate() {
        let Some(identity) = stamps.get(&emission.port) else {
            continue;
        };
        let envelope = &emission.envelope;
        let marked = if crate::graph::QueryChangeCodec::is_query_output(envelope) {
            crate::graph::GraphProducerProgress::from_query_envelope(envelope)
        } else {
            crate::graph::GraphProducerProgress::from_envelope(envelope)
        }
        .map_err(|error| emission_error(node, drasi_contracts::ErrorChain(&error).to_string()))?
        .is_some();
        if marked {
            continue;
        }
        let output = &mut stamped.get_or_insert_with(|| emissions.to_vec())[index];
        let sequence = output.envelope.system().sequence();
        crate::graph::GraphProducerProgress::stamp(&mut output.envelope, identity, sequence)
            .map_err(|error| {
                emission_error(node, drasi_contracts::ErrorChain(&error).to_string())
            })?;
    }
    Ok(stamped)
}

pub(super) fn validate_emissions(
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    emissions: &[OutputEnvelope],
) -> GraphResult<()> {
    let mut pending = sequences.clone();
    let mut identities = std::collections::HashSet::new();
    for emission in emissions {
        emission.envelope.validate_lineage()?;
        let port = node
            .descriptor
            .ports()
            .iter()
            .find(|port| port.id() == &emission.port)
            .ok_or_else(|| emission_error(node, "unknown output port"))?;
        if port.direction() != PortDirection::Output {
            return Err(emission_error(node, "emission targets an input port"));
        }
        if port.kind() != PortKind::Data {
            return Err(emission_error(
                node,
                "emission targets a non-data output port",
            ));
        }
        validate_schema(port.schema(), emission.envelope.changes().schema())?;
        if node
            .output_streams
            .get(&emission.port)
            .is_some_and(|stream| stream != emission.envelope.system().stream())
        {
            return Err(emission_error(
                node,
                "stream is not owned by this producer/output port",
            ));
        }
        let sequence = emission.envelope.system().sequence();
        // The graph marks every output with its producer's position, whose
        // sequence starts at 1.
        if sequence == 0 {
            return Err(emission_error(node, "output sequence must be at least 1"));
        }
        if pending
            .get(&emission.port)
            .is_some_and(|previous| sequence <= *previous)
        {
            return Err(emission_error(
                node,
                "output sequence must strictly increase",
            ));
        }
        if emission
            .envelope
            .system()
            .control()
            .is_some_and(|control| control.kind() == edge_delivery::SUBSCRIPTION_START)
        {
            return Err(emission_error(
                node,
                "the subscription start control is reserved for the graph",
            ));
        }
        if !identities.insert(emission.envelope.id()) {
            return Err(emission_error(
                node,
                "duplicate logical envelope ID in transform result",
            ));
        }
        pending.insert(emission.port.clone(), sequence);
    }
    *sequences = pending;
    Ok(())
}
