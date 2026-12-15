// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration and runtime information of continuous models, the one
//! collection of DrasiLib's API that holds every kind of continuous model:
//! Continuous Queries and every other kind alike.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::schema::{AssignedQueryConfig, ComponentId, ComponentName, QueryConfig};
use crate::component_events::ComponentStatus;
use drasi_contracts::definition::ComponentEntry;
use drasi_contracts::ComponentSemanticKind;

/// A continuous model to add or the configuration to update one with.
///
/// A Continuous Query can be given in DrasiLib's query form
/// ([`QueryConfig`], built with [`crate::Query`]); every kind, Continuous
/// Queries included, can be given as the entry a graph definition writes
/// under `continuousModels`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ContinuousModelConfig {
    /// A Continuous Query in DrasiLib's query form.
    Query(QueryConfig),
    /// A continuous model of any kind, as a graph definition entry.
    Entry(ContinuousModelEntry),
}

/// A continuous model as a graph definition writes it: its name and its
/// entry under `continuousModels`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuousModelEntry {
    /// The component's name.
    pub name: ComponentName,
    /// The entry: kind, inputs, configuration and settings.
    pub entry: ComponentEntry,
}

impl ContinuousModelConfig {
    /// The continuous model's name.
    pub fn name(&self) -> &ComponentName {
        match self {
            Self::Query(query) => &query.name,
            Self::Entry(entry) => &entry.name,
        }
    }

    /// The Continuous Query configuration, for the query form.
    pub fn as_query(&self) -> Option<&QueryConfig> {
        match self {
            Self::Query(query) => Some(query),
            Self::Entry(_) => None,
        }
    }
}

impl From<QueryConfig> for ContinuousModelConfig {
    fn from(query: QueryConfig) -> Self {
        Self::Query(query)
    }
}

impl From<ContinuousModelEntry> for ContinuousModelConfig {
    fn from(entry: ContinuousModelEntry) -> Self {
        Self::Entry(entry)
    }
}

/// The accepted configuration of a continuous model, with its UUID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AssignedContinuousModelConfig {
    /// A Continuous Query declared in DrasiLib's query form.
    Query(AssignedQueryConfig),
    /// A continuous model of any kind, as the stored configuration's
    /// definition entry.
    Entry {
        /// The component's UUID.
        id: ComponentId,
        /// The component's name.
        name: ComponentName,
        /// The entry: kind, inputs, configuration and settings.
        entry: ComponentEntry,
    },
}

impl AssignedContinuousModelConfig {
    /// The continuous model's UUID.
    pub fn id(&self) -> &ComponentId {
        match self {
            Self::Query(query) => &query.id,
            Self::Entry { id, .. } => id,
        }
    }

    /// The continuous model's name.
    pub fn name(&self) -> &ComponentName {
        match self {
            Self::Query(query) => &query.name,
            Self::Entry { name, .. } => name,
        }
    }

    /// The Continuous Query configuration, for a query declared in the
    /// query form.
    pub fn query(&self) -> Option<&AssignedQueryConfig> {
        match self {
            Self::Query(query) => Some(query),
            Self::Entry { .. } => None,
        }
    }

    /// The Continuous Query configuration, for a query declared in the
    /// query form.
    pub fn into_query(self) -> Option<AssignedQueryConfig> {
        match self {
            Self::Query(query) => Some(query),
            Self::Entry { .. } => None,
        }
    }

    /// The configuration to add or update the continuous model with.
    pub fn into_authoring(self) -> ContinuousModelConfig {
        match self {
            Self::Query(query) => ContinuousModelConfig::Query(query.into_authoring()),
            Self::Entry { name, entry, .. } => {
                ContinuousModelConfig::Entry(ContinuousModelEntry { name, entry })
            }
        }
    }
}

/// The runtime information of a continuous model of any kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContinuousModelRuntime {
    /// The component's UUID.
    pub id: ComponentId,
    /// Current graph-owned name.
    pub name: ComponentName,
    /// The implementation kind (for example `drasi.continuous-model/query`).
    pub model_type: String,
    /// The kind DrasiLib reports for it: `continuousQuery` for a Continuous
    /// Query, otherwise its declared kind or `continuousModel`.
    pub semantic_kind: ComponentSemanticKind,
    /// Current status.
    pub status: ComponentStatus,
    /// The error when status is Error, the last error of a retry in place
    /// while status is Running, or what the component waits for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// The sources and continuous models it reads.
    pub inputs: Vec<super::ComponentReference>,
    /// The component's configuration, including secrets.
    pub properties: HashMap<String, serde_json::Value>,
}
