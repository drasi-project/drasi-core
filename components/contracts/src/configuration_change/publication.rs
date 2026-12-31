// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A configuration change as graph data (specification 7.6): the changes
//! that the `drasi.source/configuration-changes` source sends for it, and the
//! items of a whole configuration, which a reader of that source starts
//! with.
//!
//! Each record is published as the items below, with the labels DrasiLib's
//! topology source uses for the same things:
//!
//! | Record | Items | Id |
//! |---|---|---|
//! | change | node `ConfigurationChange` | `change:<revision>` |
//! | `instance` | node `Instance` | `instance:<instance ID>` |
//! | `graph` | node `Graph` | `graph:<graph ID>` |
//! | `resource` | node `BundleResource` | `resource:<resource ID>` |
//! | `component` | node `Component`; relation `HAS_COMPONENT` from its `Graph`; relation `USES_RESOURCE` to each resource bound to it | the component ID |
//! | `connection` | relation `FLOWS_TO` from producer to subscriber | `flows-to:<producer>:<port>:<subscriber>:<port>` |
//!
//! Identifiers other than component IDs and revisions are hex-encoded in an
//! id, so a delimiter in an identifier cannot alias another item.
//!
//! A node's properties are its record's fields in their stored form, so the
//! changes lose nothing: `config` holds literals and unresolved
//! references, never a resolved secret. A component's role is written as a
//! definition names it (`source`, `continuousModel`, `reaction`, `service`,
//! `bootstrapProvider`); its author-named bindings (`stateStore`, `identity`,
//! `delivery` and the rest) and a resource's declaration (`role`,
//! `ownership`, `binding`) and entry (`kind` and its settings) are
//! properties of their own. An update carries its record's before image, a
//! deletion the deleted image, and the plan of each component update is on
//! the change's node, under `plans`. That node says the `mode` of the change
//! (`bestEffort` or `allOrNothing`) and, for a change that puts an earlier
//! configuration back, the revision that it `reverses` and the `reason`.

use std::collections::BTreeMap;

use anyhow::Context;
use serde::Serialize;
use serde_json::{Map, Value};

use super::{ChangeRecord, ComponentRecord, ConfigurationChange, ConfigurationOperation};
use crate::contract::{Change, Changes, Item, Node, Relation};

/// The label of a change's own node.
pub const CHANGE_LABEL: &str = "ConfigurationChange";

/// Where a configuration is published: the instance and graph its records
/// belong to.
#[derive(Debug, Clone, Copy)]
pub struct Publication<'a> {
    /// The instance's ID, the key of its `Instance` node.
    pub instance_id: &'a str,
    /// The graph's ID, the key of the `Graph` node each component's
    /// `HAS_COMPONENT` relation starts from.
    pub graph_id: &'a str,
}

impl ConfigurationChange {
    /// The change as graph data (see the [module documentation](self)): the
    /// change's own node, then the items of each operation in order. They have
    /// one cause, so they are one record.
    ///
    /// # Errors
    ///
    /// Returns an error when a record cannot be written as properties.
    pub fn to_changes(&self, publication: &Publication<'_>) -> anyhow::Result<Changes> {
        let mut changes = vec![Change::insert(publication.change(self)?)];
        for operation in &self.operations {
            match operation {
                ConfigurationOperation::Added { record } => {
                    let items = publication.record(record)?;
                    changes.extend(items.into_iter().map(Change::insert));
                }
                ConfigurationOperation::Updated { before, after, .. } => {
                    let before = publication.record(before)?;
                    let mut before: BTreeMap<_, _> = before
                        .into_iter()
                        .map(|item| (item.id().to_owned(), item))
                        .collect();
                    for item in publication.record(after)? {
                        match before.remove(item.id()) {
                            Some(previous) if previous == item => {}
                            Some(previous) => {
                                changes.push(Change::update(item).with_before(previous));
                            }
                            None => changes.push(Change::insert(item)),
                        }
                    }
                    changes.extend(before.into_values().map(deleted));
                }
                ConfigurationOperation::Deleted { before } => {
                    let items = publication.record(before)?;
                    changes.extend(items.into_iter().rev().map(deleted));
                }
            }
        }
        Ok(changes)
    }
}

/// The items of a whole configuration, `records`, as its changes publish them
/// (see the [module documentation](self)). Change nodes are not part of it.
///
/// # Errors
///
/// Returns an error when a record cannot be written as properties.
pub fn configuration_items<'r>(
    records: impl IntoIterator<Item = &'r ChangeRecord>,
    publication: &Publication<'_>,
) -> anyhow::Result<Vec<Item>> {
    let mut items = Vec::new();
    for record in records {
        items.extend(publication.record(record)?);
    }
    Ok(items)
}

fn deleted(before: Item) -> Change {
    Change::delete(before.id()).with_before(before)
}

/// `value` as hexadecimal text, for an identifier inside a key.
fn hex(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn object(value: &impl Serialize) -> anyhow::Result<Map<String, Value>> {
    match serde_json::to_value(value)? {
        Value::Object(object) => Ok(object),
        Value::Null => Ok(Map::new()),
        other => anyhow::bail!("expected an object, found {other}"),
    }
}

/// Moves the members of the object `field` of `properties` into
/// `properties`, refusing a member that would replace another.
fn flatten(properties: &mut Map<String, Value>, field: &str) -> anyhow::Result<()> {
    let Some(value) = properties.remove(field) else {
        return Ok(());
    };
    let Value::Object(members) = value else {
        anyhow::bail!("`{field}` is not an object");
    };
    for (name, member) in members {
        anyhow::ensure!(
            !properties.contains_key(&name),
            "`{field}.{name}` would replace the property `{name}`"
        );
        properties.insert(name, member);
    }
    Ok(())
}

fn node(id: &str, label: &str, properties: Map<String, Value>) -> Item {
    let node = Node::new(label, id);
    let set = |node: Node, (name, value): (String, Value)| node.set(&name, value);
    properties.into_iter().fold(node, set).into()
}

fn relation(
    id: &str,
    label: &str,
    (from, to): (&str, &str),
    properties: Map<String, Value>,
) -> Item {
    let relation = Relation::new(label, id, from, to);
    let set = |relation: Relation, (name, value): (String, Value)| relation.set(&name, value);
    properties.into_iter().fold(relation, set).into()
}

impl Publication<'_> {
    fn graph_key(&self) -> String {
        format!("graph:{}", hex(self.graph_id))
    }

    fn change(&self, change: &ConfigurationChange) -> anyhow::Result<Item> {
        let mut properties = Map::new();
        properties.insert("revision".into(), change.revision.into());
        properties.insert("fromRevision".into(), change.from_revision.into());
        properties.insert("requestId".into(), change.request_id.clone().into());
        if let Some(owner) = &change.owner {
            properties.insert("owner".into(), owner.clone().into());
        }
        properties.insert("mode".into(), serde_json::to_value(change.mode)?);
        if let Some(reversed) = change.reverses {
            properties.insert("reverses".into(), reversed.into());
        }
        if let Some(reason) = &change.reason {
            properties.insert("reason".into(), serde_json::to_value(reason)?);
        }
        properties.insert(
            "directives".into(),
            serde_json::to_value(&change.directives)?,
        );
        let mut plans = Map::new();
        for operation in &change.operations {
            if let ConfigurationOperation::Updated {
                after: ChangeRecord::Component(component),
                plan: Some(plan),
                ..
            } = operation
            {
                plans.insert(component.id.to_string(), serde_json::to_value(plan)?);
            }
        }
        if !plans.is_empty() {
            properties.insert("plans".into(), Value::Object(plans));
        }
        let id = format!("change:{}", change.revision);
        Ok(node(&id, CHANGE_LABEL, properties))
    }

    /// The items of `record`, its node first.
    fn record(&self, record: &ChangeRecord) -> anyhow::Result<Vec<Item>> {
        Ok(match record {
            ChangeRecord::Instance(instance) => {
                let mut properties = object(&instance.settings)?;
                properties.insert("id".into(), self.instance_id.into());
                let key = format!("instance:{}", hex(self.instance_id));
                vec![node(&key, "Instance", properties)]
            }
            ChangeRecord::Graph(graph) => {
                let mut properties = object(graph)?;
                let id = properties
                    .remove("graphId")
                    .context("a graph record has its ID")?;
                properties.insert("id".into(), id);
                let key = format!("graph:{}", hex(&graph.graph_id));
                vec![node(&key, "Graph", properties)]
            }
            ChangeRecord::Resource(resource) => {
                let mut properties = object(resource)?;
                flatten(&mut properties, "specification")?;
                flatten(&mut properties, "entry")?;
                let key = format!("resource:{}", hex(resource.id.as_str()));
                vec![node(&key, "BundleResource", properties)]
            }
            ChangeRecord::Component(component) => self.component(component)?,
            ChangeRecord::Connection(connection) => {
                let key = format!(
                    "flows-to:{}:{}:{}:{}",
                    connection.producer,
                    hex(connection.output_port.as_str()),
                    connection.subscriber,
                    hex(connection.input_port.as_str())
                );
                let ends = (connection.producer.as_str(), connection.subscriber.as_str());
                vec![relation(&key, "FLOWS_TO", ends, object(connection)?)]
            }
        })
    }

    fn component(&self, component: &ComponentRecord) -> anyhow::Result<Vec<Item>> {
        let id = component.id.as_str();
        let mut properties = object(component)?;
        properties.insert("role".into(), component.role.as_str().into());
        flatten(&mut properties, "bindings")?;
        let graph = self.graph_key();
        let mut items = vec![
            node(id, "Component", properties),
            relation(
                &format!("has-component:{id}"),
                "HAS_COMPONENT",
                (&graph, id),
                Map::new(),
            ),
        ];
        let mut resources: Vec<_> = component
            .dependencies
            .values()
            .flatten()
            .chain(&component.resources)
            .collect();
        resources.sort();
        resources.dedup();
        for resource in resources {
            let resource = hex(resource.as_str());
            items.push(relation(
                &format!("uses-resource:{id}:{resource}"),
                "USES_RESOURCE",
                (id, &format!("resource:{resource}")),
                Map::new(),
            ));
        }
        Ok(items)
    }
}
