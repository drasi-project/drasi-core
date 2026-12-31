// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::{contract::prelude::*, validate_identifier};
use drasi_core::models;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Runs one Continuous Query.
///
/// No setting is `live` or `keeps_data`: each of them changes what the result is,
/// so the query begins again.
#[derive(Debug, Clone, PartialEq, Settings)]
pub struct QuerySettings {
    /// The continuous query text.
    pub query: String,
    /// The language of the text.
    #[setting(default = QueryLanguage::Cypher)]
    pub language: QueryLanguage,
    /// Relations that the query makes between nodes with equal properties, also
    /// between nodes of different inputs.
    #[setting(default = Vec::new())]
    pub joins: Vec<QueryJoin>,
    /// The labels that an input is asked for when the query starts, by IN port. An
    /// input that is not here is asked for the labels of the text. An empty list
    /// asks for every label.
    #[setting(default = BTreeMap::new())]
    pub labels: BTreeMap<String, Vec<String>>,
    /// What the readers of the result see of it.
    #[setting(default = ResultSettings::default())]
    pub result: ResultSettings,
}

/// The language of a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum QueryLanguage {
    /// openCypher.
    Cypher,
    /// ISO GQL.
    Gql,
}

/// A relation that a query makes between nodes with equal properties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryJoin {
    /// The label of the relation in the text of the query.
    pub id: String,
    /// The two or more sides of the relation.
    pub keys: Vec<QueryJoinKey>,
}

/// One side of a [`QueryJoin`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryJoinKey {
    /// The label of the nodes.
    pub label: String,
    /// The property whose value is the same on each side.
    pub property: String,
}

/// What the readers of a result see of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ResultSettings {
    /// The label of the rows, for another query that reads them.
    pub label: String,
}

impl Default for ResultSettings {
    fn default() -> Self {
        Self {
            label: "Result".to_owned(),
        }
    }
}

impl QuerySettings {
    /// What is wrong that the types of the settings do not say.
    pub(super) fn check(&self) -> Faults {
        let mut faults = Faults::default();
        let name_at = |faults: &mut Faults, place: String, name: &str| {
            if let Err(error) = validate_identifier("name", name) {
                faults.add(place, error);
            }
        };
        let mut ids = BTreeSet::new();
        for (number, QueryJoin { id, keys }) in self.joins.iter().enumerate() {
            let place = format!("config.joins[{number}]");
            name_at(&mut faults, format!("{place}.id"), id);
            if !ids.insert(id) {
                faults.add(format!("{place}.id"), format!("`{id}` is there twice"));
            }
            if keys.len() < 2 {
                faults.add(
                    format!("{place}.keys"),
                    format!("`{id}` needs two keys or more"),
                );
            }
            for (number, key) in keys.iter().enumerate() {
                let place = format!("{place}.keys[{number}]");
                name_at(&mut faults, format!("{place}.label"), &key.label);
                name_at(&mut faults, format!("{place}.property"), &key.property);
            }
        }
        if self.result.label.is_empty() {
            faults.add("config.result.label", "the label is empty");
        }
        faults
    }
}

impl From<&QueryJoin> for models::QueryJoin {
    fn from(join: &QueryJoin) -> Self {
        let key = |key: &QueryJoinKey| models::QueryJoinKey {
            label: key.label.clone(),
            property: key.property.clone(),
        };
        Self {
            id: join.id.clone(),
            keys: join.keys.iter().map(key).collect(),
        }
    }
}
