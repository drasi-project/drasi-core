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

//! Structural validation of a desired graph definition. New checks belong here, not in a caller.

use super::*;

pub(crate) fn validate_definition(desired: &DesiredTopology) -> GraphResult<()> {
    if desired.version != crate::graph::engine::DESIRED_TOPOLOGY_VERSION {
        return Err(topology(
            "unsupported desired topology version; rebuild UUID/name definitions and use fresh state (migration is not supported)",
        ));
    }
    crate::graph::engine::validate_identifier("graph", &desired.graph_id)?;
    describe(desired)?;
    let ids: BTreeSet<_> = desired
        .components
        .iter()
        .map(|node| node.descriptor.id())
        .collect();
    let resources: BTreeSet<_> = desired
        .resources
        .iter()
        .map(|resource| &resource.id)
        .collect();
    if desired.recovery_requirements.iter().any(|requirement| {
        requirement.guarantees.is_empty() || !ids.contains(&requirement.subscriber)
    }) {
        return Err(topology(
            "recovery assertion requires a known subscriber and at least one guarantee",
        ));
    }
    if desired
        .control_connections
        .iter()
        .any(|(from, to)| from == to || !ids.contains(from) || !ids.contains(to))
        || desired
            .subscriptions
            .iter()
            .any(|(from, to)| from == to || !ids.contains(to))
        || desired
            .readiness_required
            .iter()
            .any(|id| !ids.contains(id))
        || desired.component_resources.iter().any(|(id, values)| {
            !ids.contains(id) || values.iter().any(|value| !resources.contains(value))
        })
        || desired.component_plugins.keys().any(|id| !ids.contains(id))
        || desired
            .resource_configurations
            .keys()
            .any(|id| !resources.contains(id))
    {
        return Err(topology(
            "desired topology references undeclared nodes or resources",
        ));
    }
    for (id, entry) in &desired.resource_configurations {
        entry
            .validate()
            .map_err(|error| topology(format!("resource {id}: {error}")))?;
    }
    for node in &desired.components {
        if let ComponentConstruction::Factory(spec) = &node.construction {
            if spec.descriptor != node.descriptor
                || spec.role != node.role
                || spec.completion != node.completion
            {
                return Err(topology(
                    "factory specification and desired interface disagree",
                ));
            }
        }
    }
    for plugin in desired.component_plugins.values() {
        crate::graph::engine::validate_identifier("plugin", &plugin.id)?;
        crate::graph::engine::validate_identifier("plugin version", &plugin.version)?;
    }
    Ok(())
}

/// The only explicit bootstrap relationship is an owner attaching its seed
/// provider. A producer's data binding owns the lane to each subscriber.
pub(in crate::graph) fn validate_bootstrap_relationships(
    ids: &BTreeMap<ComponentId, usize>,
    nodes: &[NodeSnapshot],
    edges: &[EdgeSnapshot],
) -> GraphResult<()> {
    let is_bootstrap = |edge: &EdgeSnapshot| {
        nodes[ids[&edge.definition.from.component]]
            .descriptor
            .ports()
            .iter()
            .any(|port| {
                port.id() == &edge.definition.from.port
                    && port.kind() == crate::graph::engine::PortKind::Bootstrap
            })
    };
    let mut subscribers: BTreeMap<&ComponentId, Vec<&EdgeSnapshot>> = BTreeMap::new();
    for edge in edges.iter().filter(|edge| is_bootstrap(edge)) {
        subscribers
            .entry(&edge.definition.to.component)
            .or_default()
            .push(edge);
    }
    for (subscriber, incoming) in subscribers {
        if incoming.iter().any(|edge| {
            nodes[ids[&edge.definition.from.component]].role
                != crate::graph::engine::ComponentRole::BootstrapProvider
        }) {
            return Err(topology(format!(
                "{subscriber}: an explicit bootstrap edge must be a provider attachment; connect the data ports to initialize from upstream"
            )));
        }
        if incoming.len() != 1 {
            return Err(topology(format!(
                "{subscriber} can have only one startup provider"
            )));
        }
    }
    Ok(())
}
