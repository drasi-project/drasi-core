// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A configuration change as graph data (specification 7.6): the change set
//! the `drasi.lib/configuration-changes` source publishes for it, and the
//! graph elements of a whole configuration, which that source bootstraps
//! with.
//!
//! Each record is published as the elements below, every one in the
//! publishing source's namespace and with the labels DrasiLib's topology
//! source uses for the same things:
//!
//! | Record | Elements | Key |
//! |---|---|---|
//! | change | node `ConfigurationChange` | `change:<revision>` |
//! | `instance` | node `Instance` | `instance:<instance ID>` |
//! | `graph` | node `Graph` | `graph:<graph ID>` |
//! | `resource` | node `BundleResource` | `resource:<resource ID>` |
//! | `component` | node `Component`; relation `HAS_COMPONENT` from its `Graph`; relation `USES_RESOURCE` to each resource bound to it | the component ID |
//! | `connection` | relation `FLOWS_TO` from producer to consumer | `flows-to:<producer>:<port>:<consumer>:<port>` |
//!
//! Identifiers other than component IDs and revisions are hex-encoded in a
//! key, so a delimiter in an identifier cannot alias another element.
//!
//! A node's properties are its record's fields in their stored form, so the
//! change set loses nothing: `config` holds literals and unresolved
//! references, never a resolved secret. A component's role is written as a
//! definition names it (`source`, `transformer`, `reaction`, `service`,
//! `bootstrapProvider`); its author-named bindings (`storage`, `identity`,
//! `delivery` and the rest) and a resource's declaration (`role`,
//! `ownership`, `binding`) and entry (`kind` and its settings) are
//! properties of their own. An update carries its record's before image, a
//! deletion the deleted image, and the plan of each component update is on
//! the change's node, under `plans`.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use drasi_core_types::models::{Element, ElementMetadata, ElementPropertyMap, ElementReference};
use serde::Serialize;
use serde_json::{Map, Value};

use super::{ChangeRecord, ComponentRecord, ConfigurationChange, ConfigurationOperation};
use crate::{
    ChangeOperation, ChangeSet, ChangeSetId, ChangeSetRef, ComponentId, ComponentRole,
    ElementImage, GraphChangeCodec, Record, StreamId, UpdateSemantics,
};

/// The label of a change's own node.
pub const CHANGE_LABEL: &str = "ConfigurationChange";

/// Where a configuration is published: the instance and graph its records
/// belong to, and the source whose namespace its elements are in.
#[derive(Debug, Clone, Copy)]
pub struct Publication<'a> {
    /// The instance's ID, the key of its `Instance` node.
    pub instance_id: &'a str,
    /// The graph's ID, the key of the `Graph` node each component's
    /// `HAS_COMPONENT` relation starts from.
    pub graph_id: &'a str,
    /// The publishing source.
    pub source: &'a ComponentId,
}

impl ConfigurationChange {
    /// The change as one change set of graph elements on `stream`, numbered
    /// by its revision (see the [module documentation](self)): the change's
    /// own node, then the elements of each operation in order.
    ///
    /// # Errors
    ///
    /// Returns an error when a record cannot be written as properties or an
    /// element cannot be encoded.
    pub fn to_change_set(
        &self,
        publication: &Publication<'_>,
        stream: &StreamId,
    ) -> anyhow::Result<ChangeSetRef> {
        let mut changes = Changes::default();
        changes.added(publication.change(self)?)?;
        for operation in &self.operations {
            match operation {
                ConfigurationOperation::Added { record } => {
                    for (_, element) in publication.record(record)? {
                        changes.added(element)?;
                    }
                }
                ConfigurationOperation::Updated { before, after, .. } => {
                    let mut before: BTreeMap<String, Element> =
                        publication.record(before)?.into_iter().collect();
                    for (key, element) in publication.record(after)? {
                        match before.remove(&key) {
                            Some(previous) if previous == element => {}
                            Some(previous) => changes.updated(previous, element)?,
                            None => changes.added(element)?,
                        }
                    }
                    for element in before.into_values() {
                        changes.deleted(element)?;
                    }
                }
                ConfigurationOperation::Deleted { before } => {
                    for (_, element) in publication.record(before)?.into_iter().rev() {
                        changes.deleted(element)?;
                    }
                }
            }
        }
        Ok(ChangeSet::try_new(
            ChangeSetId::try_new(
                stream.as_str(),
                Bytes::copy_from_slice(&self.revision.to_be_bytes()),
            )?,
            GraphChangeCodec::schema().descriptor().clone(),
            changes.operations,
        )?)
    }
}

/// The elements of a whole configuration, `records`, as a snapshot of what
/// its changes publish (see the [module documentation](self)). Change nodes
/// are not part of it.
///
/// # Errors
///
/// Returns an error when a record cannot be written as properties.
pub fn configuration_elements<'r>(
    records: impl IntoIterator<Item = &'r ChangeRecord>,
    publication: &Publication<'_>,
) -> anyhow::Result<Vec<Element>> {
    let mut elements = Vec::new();
    for record in records {
        elements.extend(
            publication
                .record(record)?
                .into_iter()
                .map(|(_, element)| element),
        );
    }
    Ok(elements)
}

#[derive(Default)]
struct Changes {
    operations: Vec<ChangeOperation>,
}

impl Changes {
    fn ordinal(&self) -> anyhow::Result<u64> {
        Ok(u64::try_from(self.operations.len())?)
    }

    fn added(&mut self, element: Element) -> anyhow::Result<()> {
        self.operations.push(ChangeOperation::Added {
            ordinal: self.ordinal()?,
            after: record(&element)?,
        });
        Ok(())
    }

    fn updated(&mut self, before: Element, after: Element) -> anyhow::Result<()> {
        self.operations.push(ChangeOperation::Updated {
            ordinal: self.ordinal()?,
            before: Some(record(&before)?),
            after: record(&after)?,
            semantics: UpdateSemantics::Replace,
        });
        Ok(())
    }

    fn deleted(&mut self, before: Element) -> anyhow::Result<()> {
        let before = record(&before)?;
        self.operations.push(ChangeOperation::Deleted {
            ordinal: self.ordinal()?,
            identity: before.reference().clone(),
            before: Some(before),
        });
        Ok(())
    }
}

fn record(element: &Element) -> anyhow::Result<Record> {
    Ok(GraphChangeCodec::element_record(&ElementImage::try_from(
        element,
    )?)?)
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

/// The role as a definition names its section's members.
fn role_name(role: ComponentRole) -> &'static str {
    match role {
        ComponentRole::Source => "source",
        ComponentRole::Transformer => "transformer",
        ComponentRole::Reaction => "reaction",
        ComponentRole::Service => "service",
        ComponentRole::BootstrapProvider => "bootstrapProvider",
    }
}

impl Publication<'_> {
    fn reference(&self, key: &str) -> ElementReference {
        ElementReference::new(self.source.as_str(), key)
    }

    fn node(&self, key: &str, label: &str, properties: Map<String, Value>) -> Element {
        Element::Node {
            metadata: ElementMetadata {
                reference: self.reference(key),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 0,
            },
            properties: ElementPropertyMap::from(Value::Object(properties)),
        }
    }

    fn relation(
        &self,
        key: &str,
        label: &str,
        from: &str,
        to: &str,
        properties: Map<String, Value>,
    ) -> Element {
        Element::Relation {
            metadata: ElementMetadata {
                reference: self.reference(key),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 0,
            },
            in_node: self.reference(from),
            out_node: self.reference(to),
            properties: ElementPropertyMap::from(Value::Object(properties)),
        }
    }

    fn graph_key(&self) -> String {
        format!("graph:{}", hex(self.graph_id))
    }

    fn change(&self, change: &ConfigurationChange) -> anyhow::Result<Element> {
        let mut properties = Map::new();
        properties.insert("revision".into(), change.revision.into());
        properties.insert("fromRevision".into(), change.from_revision.into());
        properties.insert("requestId".into(), change.request_id.clone().into());
        if let Some(owner) = &change.owner {
            properties.insert("owner".into(), owner.clone().into());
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
        Ok(self.node(
            &format!("change:{}", change.revision),
            CHANGE_LABEL,
            properties,
        ))
    }

    /// The elements of `record`, keyed, its node first.
    fn record(&self, record: &ChangeRecord) -> anyhow::Result<Vec<(String, Element)>> {
        let keyed = |key: String, element: Element| (key, element);
        Ok(match record {
            ChangeRecord::Instance(instance) => {
                let mut properties = object(&instance.settings)?;
                properties.insert("id".into(), self.instance_id.into());
                let key = format!("instance:{}", hex(self.instance_id));
                vec![keyed(key.clone(), self.node(&key, "Instance", properties))]
            }
            ChangeRecord::Graph(graph) => {
                let mut properties = object(graph)?;
                let id = properties
                    .remove("graphId")
                    .context("a graph record has its ID")?;
                properties.insert("id".into(), id);
                let key = format!("graph:{}", hex(&graph.graph_id));
                vec![keyed(key.clone(), self.node(&key, "Graph", properties))]
            }
            ChangeRecord::Resource(resource) => {
                let mut properties = object(resource)?;
                flatten(&mut properties, "specification")?;
                flatten(&mut properties, "entry")?;
                let key = format!("resource:{}", hex(resource.id.as_str()));
                vec![keyed(
                    key.clone(),
                    self.node(&key, "BundleResource", properties),
                )]
            }
            ChangeRecord::Component(component) => self.component(component)?,
            ChangeRecord::Connection(connection) => {
                let key = format!(
                    "flows-to:{}:{}:{}:{}",
                    connection.producer,
                    hex(connection.output_port.as_str()),
                    connection.consumer,
                    hex(connection.input_port.as_str())
                );
                vec![keyed(
                    key.clone(),
                    self.relation(
                        &key,
                        "FLOWS_TO",
                        connection.producer.as_str(),
                        connection.consumer.as_str(),
                        object(connection)?,
                    ),
                )]
            }
        })
    }

    fn component(&self, component: &ComponentRecord) -> anyhow::Result<Vec<(String, Element)>> {
        let id = component.id.as_str();
        let mut properties = object(component)?;
        properties.insert("role".into(), role_name(component.role).into());
        flatten(&mut properties, "bindings")?;
        let mut elements = vec![(id.to_owned(), self.node(id, "Component", properties))];
        let owner = format!("has-component:{id}");
        elements.push((
            owner.clone(),
            self.relation(&owner, "HAS_COMPONENT", &self.graph_key(), id, Map::new()),
        ));
        let mut resources: Vec<_> = component
            .dependencies
            .values()
            .flatten()
            .chain(&component.resources)
            .collect();
        resources.sort();
        resources.dedup();
        for resource in resources {
            let key = format!("uses-resource:{id}:{}", hex(resource.as_str()));
            elements.push((
                key.clone(),
                self.relation(
                    &key,
                    "USES_RESOURCE",
                    id,
                    &format!("resource:{}", hex(resource.as_str())),
                    Map::new(),
                ),
            ));
        }
        Ok(elements)
    }
}
