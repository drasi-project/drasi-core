// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph as graph data: the items that `drasi.source/topology` sends.

use std::collections::BTreeMap;

use drasi_contracts::contract::{Item, Node, Relation};
use serde_json::Value;

use super::entities::encode_entity_key as encode;
use super::*;

/// A state's name in the items: the type's own serialized form, never its `Debug`
/// text.
fn state_name(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn members(properties: Value) -> serde_json::Map<String, Value> {
    match properties {
        Value::Object(members) => members,
        _ => serde_json::Map::new(),
    }
}

fn node_item(id: &str, label: &str, properties: Value) -> Item {
    let set = |node: Node, (name, value): (String, Value)| node.set(&name, value);
    let node = Node::new(label, id);
    members(properties).into_iter().fold(node, set).into()
}

fn relation_item(id: &str, label: &str, from: &str, to: &str, properties: Value) -> Item {
    let set = |relation: Relation, (name, value): (String, Value)| relation.set(&name, value);
    let relation = Relation::new(label, id, from, to);
    members(properties).into_iter().fold(relation, set).into()
}

/// The items of one publication, by their ids.
///
/// Raw configuration, secrets, failure messages and handles are not emitted.
/// Component `role` is its role and `kind` its kind (`<publisher>.<role>/<name>`),
/// absent for a component a program built without a component type.
/// Plugin nodes use authoritative host observations, then explicit component type or
/// descriptor provenance; repeated provenance counts a dependent component once.
/// Version-specific `Plugin` nodes retain their existing keys and
/// `USES_PLUGIN` links. `VERSION_OF` links connect them to unversioned
/// `PluginFamily` nodes with version and distinct-component counts.
///
/// A `FLOWS_TO` relation is one bound connection. A connection that waits for an
/// endpoint is a `Relationship` node, which retains its endpoints even when a
/// component is absent; its endpoint links are emitted only for present components.
/// `USES_RESOURCE` includes component type and attached-provider dependencies.
/// `DEPENDS_ON_DATA` is from a subscriber to a producer that is present; it describes
/// the connection, not another delivery or activation policy.
pub(crate) fn items(view: &GraphInspection) -> BTreeMap<String, Item> {
    let mut items = BTreeMap::new();
    let topology = view.topology();
    items.insert("graph".into(), node_item("graph", "Graph", serde_json::json!({
        "id": topology.graph_id, "revision": topology.revision.0, "runEpoch": topology.run_epoch,
    })));
    for (id, entity) in &topology.nodes {
        let key = id.key();
        match entity {
            GraphEntity::Component(component) => {
                let node = &component.desired;
                let observed = component.observed.as_ref();
                let plugin = component.plugin_identity();
                let (construction, implementation, configuration_version) =
                    match &component.construction {
                        ComponentEntityConstruction::Factory {
                            implementation,
                            configuration_version,
                        } => (
                            "Factory",
                            Some(implementation),
                            Some(*configuration_version),
                        ),
                        ComponentEntityConstruction::External => ("External", None, None),
                    };
                let ports: Vec<_> = node
                    .descriptor
                    .ports()
                    .iter()
                    .map(|port| {
                        serde_json::json!({
                            "id": port.id().as_str(), "direction": state_name(port.direction()),
                            "schemaId": port.schema().id().as_str(),
                            "schemaVersion": port.schema().version().value(),
                            "encoding": port.schema().encoding(),
                        })
                    })
                    .collect();
                items.insert(key.clone(), node_item(&key, "Component", serde_json::json!({
                    "id": node.descriptor.id().as_str(), "name": node.name.as_str(),
                    "role": state_name(node.role),
                    "kind": component.kind.as_deref(),
                    "construction": construction,
                    "implementation": implementation.map(|identity| identity.name.as_ref()),
                    "implementationVersion": implementation.map(|identity| identity.version.as_ref()),
                    "configurationVersion": configuration_version,
                    "pluginId": plugin.map(|identity| identity.id.as_ref()),
                    "pluginVersion": plugin.map(|identity| identity.version.as_ref()),
                    "ports": ports,
                    "realization": observed.map(|state| state_name(state.realization)),
                    "lifecycle": observed.map(|state| state_name(state.lifecycle)),
                    "health": observed.map(|state| state_name(state.health)),
                    "generation": observed.map(|state| state.generation.0),
                    "operation": observed.map(|state| state.operation.0),
                    "failurePhase": observed.and_then(|state| state.failure.as_ref()).map(|failure| state_name(failure.phase)),
                    "waitingFor": observed.map(|state| &state.waiting_for),
                })));
                let relation = format!("owns:{key}");
                items.insert(
                    relation.clone(),
                    relation_item(
                        &relation,
                        "HAS_COMPONENT",
                        "graph",
                        &key,
                        serde_json::json!({}),
                    ),
                );
            }
            GraphEntity::Resource(resource) => {
                let observed = resource.observed.as_ref();
                items.insert(key.clone(), node_item(&key, "BundleResource", serde_json::json!({
                    "id": resource.desired.id.as_str(), "role": state_name(resource.desired.purpose),
                    "ownership": state_name(resource.desired.ownership),
                    "realization": observed.map(|state| state_name(state.realization)),
                    "generation": observed.map(|state| state.generation),
                    "failurePhase": observed.and_then(|state| state.failure.as_ref()).map(|failure| state_name(failure.phase)),
                })));
                let relation = format!("v1:declares:{key}");
                items.insert(
                    relation.clone(),
                    relation_item(
                        &relation,
                        "HAS_RESOURCE",
                        "graph",
                        &key,
                        serde_json::json!({}),
                    ),
                );
            }
            GraphEntity::Plugin(plugin) => {
                items.insert(
                    key.clone(),
                    node_item(
                        &key,
                        "Plugin",
                        serde_json::json!({
                            "id": plugin.identity.id, "version": plugin.identity.version,
                            "dependentComponentCount": plugin.dependent_component_count(),
                        }),
                    ),
                );
            }
            GraphEntity::PluginFamily(family) => {
                items.insert(
                    key.clone(),
                    node_item(
                        &key,
                        "PluginFamily",
                        serde_json::json!({
                            "id": family.id,
                            "versionCount": family.version_count(),
                            "dependentComponentCount": family.dependent_component_count(),
                        }),
                    ),
                );
            }
        }
    }
    for link in &topology.links {
        let from = link.from.key();
        let to = link.to.key();
        let (key, label, properties) = match &link.kind {
            GraphEntityLinkKind::UsesResource => (
                format!("uses:{from}:{to}"),
                "USES_RESOURCE",
                serde_json::json!({}),
            ),
            GraphEntityLinkKind::DependsOnData => {
                if !topology.nodes.contains_key(&link.from)
                    || !topology.nodes.contains_key(&link.to)
                {
                    continue;
                }
                (
                    format!("v1:depends-on-data:{from}:{to}"),
                    "DEPENDS_ON_DATA",
                    serde_json::json!({}),
                )
            }
            GraphEntityLinkKind::DependsOnPlugin => (
                format!("v1:uses-plugin:{from}:{to}"),
                "USES_PLUGIN",
                serde_json::json!({}),
            ),
            GraphEntityLinkKind::VersionOfPlugin => (
                format!("v1:version-of:{from}:{to}"),
                "VERSION_OF",
                serde_json::json!({}),
            ),
        };
        items.insert(
            key.clone(),
            relation_item(&key, label, &from, &to, properties),
        );
    }
    for edge in view.desired.edges.iter() {
        let from = GraphEntityId::Component(edge.definition.from.component.clone()).key();
        let to = GraphEntityId::Component(edge.definition.to.component.clone()).key();
        let key = format!(
            "flow:{from}:{}:{to}:{}",
            encode(edge.definition.from.port.as_str()),
            encode(edge.definition.to.port.as_str())
        );
        let observed = view.observed.relationships.get(&edge.definition);
        items.insert(key.clone(), relation_item(&key, "FLOWS_TO", &from, &to, serde_json::json!({
            "fromPort": edge.definition.from.port.as_str(), "toPort": edge.definition.to.port.as_str(),
            "binding": observed.map(|state| state_name(state.binding)),
            "availability": observed.map(|state| state_name(state.availability)),
        })));
    }
    for relationship in view.desired.unbound_relationships.iter() {
        let edge = &relationship.definition;
        let from = GraphEntityId::Component(edge.from.component.clone()).key();
        let to = GraphEntityId::Component(edge.to.component.clone()).key();
        let key = format!(
            "unbound:{from}:{}:{to}:{}",
            encode(edge.from.port.as_str()),
            encode(edge.to.port.as_str())
        );
        let observed = view.observed.relationships.get(edge);
        items.insert(key.clone(), node_item(&key, "Relationship", serde_json::json!({
            "fromComponent": edge.from.component.as_str(), "fromPort": edge.from.port.as_str(),
            "toComponent": edge.to.component.as_str(), "toPort": edge.to.port.as_str(),
            "binding": observed.map(|state| state_name(state.binding)).unwrap_or_else(|| state_name(BindingState::Declared)),
            "orphanPermitted": relationship.policy.orphan_permitted,
        })));
        let owner = format!("declares:{key}");
        items.insert(
            owner.clone(),
            relation_item(
                &owner,
                "HAS_RELATIONSHIP",
                "graph",
                &key,
                serde_json::json!({}),
            ),
        );
        for (label, target) in [("FROM_COMPONENT", from), ("TO_COMPONENT", to)] {
            if items.contains_key(&target) {
                let relation = format!("{label}:{key}");
                items.insert(
                    relation.clone(),
                    relation_item(&relation, label, &key, &target, serde_json::json!({})),
                );
            }
        }
    }
    items
}
