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

//! Validation of component roles, edge contracts and descriptors, and the errors raised while processing.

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

// INVARIANT: declared producer; declared subscriber; declared successor
#[allow(clippy::expect_used)]
pub(super) fn dependency_order(
    ids: &BTreeMap<ComponentId, usize>,
    edges: &[DesiredRelationship],
) -> GraphResult<Vec<usize>> {
    let mut successors: BTreeMap<_, BTreeSet<_>> = ids
        .values()
        .map(|index| (*index, BTreeSet::new()))
        .collect();
    let mut indegree: BTreeMap<_, usize> = ids.values().map(|index| (*index, 0)).collect();
    for edge in edges {
        let definition = &edge.definition;
        let index = |id, unknown| ids.get(id).copied().ok_or_else(|| topology(unknown));
        let from = index(&definition.from.component, "unknown producer")?;
        let to = index(&definition.to.component, "unknown subscriber")?;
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
    // How data flows to a component of the contract is the graph's, and an object stays
    // when that names a bootstrap provider that came back.
    let same = component.descriptor() == &node.descriptor
        || matches!(component, NodeObject::Component { descriptor, .. }
            if descriptor.clone().with_flow(node.descriptor.flow().clone()) == node.descriptor);
    if !same || component.completion() != node.completion {
        return Err(emission_error(
            node,
            "descriptor or reaction completion changed",
        ));
    }
    Ok(())
}

/// Begins the observation of a hook of a component, which has until `deadline`.
pub(super) fn observe(
    node: &NodeSnapshot,
    hook: crate::observability::ObservedOperation,
    parent: &ExecutionContext,
    deadline: tokio::time::Instant,
) -> GraphResult<crate::observability::OperationObservation> {
    crate::observability::ComponentObservations::current_or_disabled()
        .begin(hook, parent, Default::default())
        .map(|observation| observation.until(deadline))
        .map_err(|error| component_error(node, "observe operation", error.into()))
}
