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

//! Validation of component roles, edge contracts, descriptors and admissions, and the errors raised while processing.

use super::*;

pub(super) fn validate_role(
    descriptor: &ComponentDescriptor,
    role: ComponentRole,
    completion: Option<ReactionCompletion>,
) -> GraphResult<()> {
    let count = |direction, kind| {
        descriptor
            .ports()
            .iter()
            .filter(|port| port.direction() == direction && port.kind() == kind)
            .count()
    };
    let inputs = count(PortDirection::Input, PortKind::Data);
    let outputs = count(PortDirection::Output, PortKind::Data);
    let bootstrap_inputs = count(PortDirection::Input, PortKind::Bootstrap);
    let bootstrap_outputs = count(PortDirection::Output, PortKind::Bootstrap);
    // Several state inputs are valid when each belongs to a distinct data
    // input. A lone bootstrap input may instead be a component-wide seed.
    let distinct_input_lanes = || {
        descriptor
            .ports()
            .iter()
            .filter(|p| p.direction() == PortDirection::Input && p.kind() == PortKind::Data)
            .filter_map(|p| descriptor.state_port_for(p.id()))
            .count()
    };
    let valid = (bootstrap_inputs <= 1 || distinct_input_lanes() == bootstrap_inputs)
        && match role {
            ComponentRole::Source => inputs == 0 && outputs > 0,
            ComponentRole::ContinuousModel => inputs > 0 && outputs > 0,
            ComponentRole::Reaction => inputs > 0 && outputs == 0 && bootstrap_outputs == 0,
            ComponentRole::Service => descriptor.ports().is_empty(),
            ComponentRole::BootstrapProvider => {
                inputs == 0 && outputs == 0 && bootstrap_inputs == 0 && bootstrap_outputs > 0
            }
        };
    if !valid || (role == ComponentRole::Reaction) != completion.is_some() {
        return Err(topology(format!(
            "invalid role/ports/completion for {}",
            descriptor.id()
        )));
    }
    if let Some(progress) = descriptor.output_progress() {
        if outputs == 0 || (role == ComponentRole::Source && progress == OutputProgress::Relay) {
            return Err(topology(format!(
                "invalid output progress for {}",
                descriptor.id()
            )));
        }
    }
    Ok(())
}

pub(super) fn validate_edge_contract(
    output: &PortDescriptor,
    input: &PortDescriptor,
    completion: Option<ReactionCompletion>,
    capabilities: &PipeCapabilities,
    requirements: &PipeRequirements,
) -> GraphResult<()> {
    if let Some(completion) = completion {
        for requirements in [requirements, output.requirements(), input.requirements()] {
            validate_reaction_completion(completion, requirements)?;
        }
        if capabilities
            .supported()
            .contains(&PipeCapability::ExplicitAcknowledgement)
        {
            validate_reaction_completion(
                completion,
                &PipeRequirements::new([PipeCapability::ExplicitAcknowledgement]),
            )?;
        }
    }
    validate_connection(output, input, capabilities)?;
    capabilities.validate(requirements)?;
    for capability in capabilities.supported() {
        if !matches!(
            capability,
            PipeCapability::FifoPerStream
                | PipeCapability::RankedEventOrder
                | PipeCapability::Backpressure
                | PipeCapability::DurableAcceptance
                | PipeCapability::ExplicitAcknowledgement
                | PipeCapability::Replay
                | PipeCapability::RetainedHistory
        ) {
            return Err(ContractError::UnsupportedCapability {
                capability: *capability,
            }
            .into());
        }
    }
    if capabilities.capacity().is_none() {
        return Err(topology(
            "every edge must declare a finite nonzero capacity",
        ));
    }
    Ok(())
}

// INVARIANT: declared producer; declared subscriber; declared successor
#[allow(clippy::expect_used)]
pub(super) fn dependency_order(
    ids: &BTreeMap<ComponentId, usize>,
    edges: &[EdgeSnapshot],
    subscriptions: &[(ComponentId, ComponentId)],
) -> GraphResult<Vec<usize>> {
    let mut successors: BTreeMap<_, BTreeSet<_>> = ids
        .values()
        .map(|index| (*index, BTreeSet::new()))
        .collect();
    let mut indegree: BTreeMap<_, usize> = ids.values().map(|index| (*index, 0)).collect();
    let links = edges
        .iter()
        .map(|edge| {
            (
                &edge.definition.from.component,
                &edge.definition.to.component,
            )
        })
        .chain(subscriptions.iter().map(|(from, to)| (from, to)));
    for (from, to) in links {
        let to = *ids.get(to).ok_or_else(|| topology("unknown subscriber"))?;
        // A declared subscription may wait for a producer that has not been added.
        let Some(&from) = ids.get(from) else {
            continue;
        };
        if successors
            .get_mut(&from)
            .expect("declared producer")
            .insert(to)
        {
            *indegree.get_mut(&to).expect("declared subscriber") += 1;
        }
    }
    let mut ready: VecDeque<_> = indegree
        .iter()
        .filter_map(|(index, degree)| (*degree == 0).then_some(*index))
        .collect();
    let mut order = Vec::new();
    while let Some(index) = ready.pop_front() {
        order.push(index);
        for successor in &successors[&index] {
            let degree = indegree.get_mut(successor).expect("declared successor");
            *degree -= 1;
            if *degree == 0 {
                ready.push_back(*successor);
            }
        }
    }
    if order.len() != ids.len() {
        return Err(topology("cycles (including self-loops) are not supported"));
    }
    Ok(order)
}

pub(super) fn component_error(
    node: &NodeSnapshot,
    operation: &'static str,
    source: anyhow::Error,
) -> GraphError {
    GraphError::Component {
        component: node.descriptor.id().clone(),
        operation,
        source,
    }
}

pub(super) fn emission_error(node: &NodeSnapshot, reason: impl Into<String>) -> GraphError {
    GraphError::Emission {
        component: node.descriptor.id().clone(),
        reason: reason.into(),
    }
}

pub(super) fn check_descriptor(component: &NodeObject, node: &NodeSnapshot) -> GraphResult<()> {
    if component.descriptor() != &node.descriptor || component.completion() != node.completion {
        return Err(emission_error(
            node,
            "descriptor or reaction completion changed",
        ));
    }
    if let Err(error) = component.output_readers().validate(&node.descriptor) {
        return Err(emission_error(node, error.to_string()));
    }
    Ok(())
}

/// A source's `source_progress` binding is its own port view, which the
/// graph keeps from its subscribers; a source with admission keeps its
/// progress in the admission journal instead.
pub(super) fn validate_source_progress(component: &NodeObject, graph_id: &str) -> GraphResult<()> {
    let NodeObject::Source(source) = component else {
        return Ok(());
    };
    let Some(progress) = source.recovery_progress() else {
        return Ok(());
    };
    if source.admission().is_some() {
        return Err(topology(
            "source admission cannot also own a separate replay boundary",
        ));
    }
    if progress.graph_id() != graph_id
        || !progress.is_port_view()
        || progress.component_id() != source.descriptor().id()
    {
        return Err(topology(
            "source progress must be the source's own port view in this graph",
        ));
    }
    Ok(())
}

/// Erase a source's admission journal when the graph owns its channel
/// resource (it holds the resource's cleanup). Borrowed journals are kept.
pub(super) async fn erase_owned_admission(
    component: &NodeObject,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<(), super::super::PipeError> {
    let NodeObject::Source(source) = component else {
        return Ok(());
    };
    let Some(admission) = source.admission() else {
        return Ok(());
    };
    if resources.values().any(|handle| {
        handle.has_cleanup()
            && handle
                .get::<super::super::QosChannel>()
                .is_ok_and(|channel| Arc::ptr_eq(&channel, admission.channel()))
    }) {
        admission.erase_journal().await?;
    }
    Ok(())
}

pub(super) fn validate_admission(
    admission: &super::super::SourceAdmission,
    node: &NodeSnapshot,
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
    scope: Option<&str>,
) -> GraphResult<()> {
    if admission.component_id() != node.descriptor.id()
        || admission.identity().graph_id() != snapshot.id.as_ref()
        || scope.is_some_and(|scope| scope != admission.identity().construction_scope())
        || node.descriptor.ports().iter().any(|port| {
            port.direction() == PortDirection::Output
                && port.kind() == PortKind::Data
                && port.id() != admission.port()
        })
        || snapshot
            .subscriptions
            .iter()
            .any(|(from, _)| from == node.descriptor.id())
        || snapshot
            .unbound_relationships
            .iter()
            .any(|edge| &edge.definition.from.component == node.descriptor.id())
    {
        return Err(emission_error(
            node,
            "source admission identity or publication boundary mismatch",
        ));
    }
    let mut outputs = snapshot
        .edges
        .iter()
        .filter(|edge| {
            &edge.definition.from.component == node.descriptor.id()
                && node
                    .descriptor
                    .ports()
                    .iter()
                    .find(|port| port.id() == &edge.definition.from.port)
                    .is_none_or(|port| port.kind() == PortKind::Data)
        })
        .peekable();
    if outputs.peek().is_none() {
        // Admission still uses its real journal. With no subscriber there is
        // no destination channel to match and no new delivery obligation.
        return if node
            .output_streams
            .get(admission.port())
            .is_none_or(|stream| stream == admission.identity().stream())
        {
            Ok(())
        } else {
            Err(emission_error(
                node,
                "source admission stream differs from its declared output",
            ))
        };
    }
    if node.output_streams.get(admission.port()) != Some(admission.identity().stream())
        || outputs.any(|edge| {
            let DesiredPipe::Qos(config) = &edge.pipe else {
                return true;
            };
            edge.definition.from.port != *admission.port()
                || config.gap_policy != super::super::ReplayGapPolicy::Strict
                || !admission.channel().matches_definition(config)
                || !resources
                    .get(&config.resource)
                    .and_then(|handle| handle.get::<super::super::QosChannel>().ok())
                    .is_some_and(|channel| Arc::ptr_eq(&channel, admission.channel()))
        })
    {
        return Err(emission_error(
            node,
            "source admission requires its actual outgoing QoS channel on every branch",
        ));
    }
    Ok(())
}
