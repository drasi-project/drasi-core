// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_core_types::schema::{NodeSchema, PropertySchema, RelationSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{RowSchema, Schema};
use crate::definition::{
    ItemSchemaEntry, PortSchemaEntry, PropertySchemaEntry, RelationSchemaEntry,
};

/// What an OUT port carries, in the one form in which a definition or a setting writes
/// it. It is the same as the calls of [`super::OutPortSpec::schema`] in code.
///
/// ```yaml
/// nodes:
///   - label: Order
///     properties: [{ name: total, dataType: float }]
/// relations:
///   - label: PLACED
///     from: Customer
///     to: Order
/// rows:
///   - label: BigOrder
///     properties: [{ name: total, dataType: float }]
/// ```
///
/// Only `label` and `name` are needed, and a name that is not known is refused. A component
/// can have it as a setting, and give each [`Schema`] of it to its port.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "PortSchemaEntry", into = "PortSchemaEntry")]
#[schemars(with = "PortSchemaEntry")]
pub struct Schemas(Vec<Schema>);

impl Schemas {
    /// The schemas: those of the nodes, then those of the relations and of the rows.
    pub fn as_slice(&self) -> &[Schema] {
        &self.0
    }
}

impl FromIterator<Schema> for Schemas {
    fn from_iter<I: IntoIterator<Item = Schema>>(schemas: I) -> Self {
        PortSchemaEntry::from(Self(schemas.into_iter().collect())).into()
    }
}

impl IntoIterator for Schemas {
    type Item = Schema;
    type IntoIter = std::vec::IntoIter<Schema>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl From<PropertySchema> for PropertySchemaEntry {
    fn from(property: PropertySchema) -> Self {
        Self {
            name: property.name,
            data_type: property.data_type,
            description: property.description,
        }
    }
}

impl From<PropertySchemaEntry> for PropertySchema {
    fn from(property: PropertySchemaEntry) -> Self {
        Self {
            name: property.name,
            data_type: property.data_type,
            description: property.description,
        }
    }
}

fn each<A: Into<B>, B>(all: Vec<A>) -> Vec<B> {
    all.into_iter().map(Into::into).collect()
}

impl From<Schemas> for PortSchemaEntry {
    fn from(schemas: Schemas) -> Self {
        let mut written = Self::default();
        for schema in schemas.0 {
            match schema {
                Schema::Node(node) => written.nodes.push(ItemSchemaEntry {
                    label: node.label,
                    properties: each(node.properties),
                }),
                Schema::Relation(relation) => written.relations.push(RelationSchemaEntry {
                    label: relation.label,
                    from: relation.from,
                    to: relation.to,
                    properties: each(relation.properties),
                }),
                Schema::Row(row) => written.rows.push(ItemSchemaEntry {
                    label: row.label,
                    properties: each(row.properties),
                }),
            }
        }
        written
    }
}

impl From<PortSchemaEntry> for Schemas {
    fn from(written: PortSchemaEntry) -> Self {
        let nodes = written.nodes.into_iter().map(|node| {
            Schema::Node(NodeSchema {
                label: node.label,
                properties: each(node.properties),
            })
        });
        let relations = written.relations.into_iter().map(|relation| {
            Schema::Relation(RelationSchema {
                label: relation.label,
                from: relation.from,
                to: relation.to,
                properties: each(relation.properties),
            })
        });
        let rows = written.rows.into_iter().map(|row| {
            Schema::Row(RowSchema {
                label: row.label,
                properties: each(row.properties),
            })
        });
        Self(nodes.chain(relations).chain(rows).collect())
    }
}
