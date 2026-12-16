// Copyright 2025 The Drasi Authors.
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

//! Configuration snapshot types for capturing point-in-time instance state.
//!
//! A [`ConfigurationSnapshot`] captures the full topology, status, and configuration
//! properties of all components in a drasi-lib instance. Hosts can serialize this
//! snapshot for inspection and use known plugin configuration contracts when
//! reconstructing an instance.
//!
//! **Important:** Source and reaction properties are the components' captured
//! configuration; they cannot be automatically deserialized back into instances.
//! The host must supply compatible plugin factories and complete construction
//! settings to reconstruct them. Properties alone do not prove an arbitrary
//! application object is reconstructible. Factory-backed definitions retain
//! their explicit recipes in
//! [`crate::graph::GraphConfigurationSnapshot`]; its
//! `reconstructible_topology` method never invents settings for opaque objects.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::component_events::ComponentStatus;
use crate::component_graph::GraphEdge;
use crate::config::schema::AssignedQueryConfig;

/// An opaque constructor has not supplied real configuration yet.
/// Hosts must retain their supplied definition or wait; never persist placeholder
/// plugin kinds and empty properties as if construction had succeeded.
#[derive(Debug, thiserror::Error)]
#[error(
    "configuration for component {component} is unavailable: its constructor has not succeeded"
)]
pub struct ComponentConfigurationUnavailable {
    /// UUID of the declaration whose configuration is unavailable.
    pub component: crate::config::ComponentId,
}

/// A point-in-time snapshot of the full drasi-lib instance configuration.
///
/// Contains the topology (components and dependency edges), lifecycle status,
/// and configuration properties of every source, continuous model and
/// reaction.
///
/// # Serialization
///
/// This type implements `Serialize` and `Deserialize`, so it can be stored
/// as JSON, YAML, or any serde-compatible format.
///
/// # Example
///
/// ```no_run
/// # use drasi_lib::DrasiLib;
/// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
/// let snapshot = core.snapshot_configuration().await?;
/// let json = serde_json::to_string_pretty(&snapshot)?;
/// std::fs::write("config-snapshot.json", &json)?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigurationSnapshot {
    /// Unique identifier of the drasi-lib instance
    pub instance_id: String,
    /// ISO 8601 timestamp when the snapshot was captured
    pub timestamp: String,
    /// All source components with their configuration properties
    pub sources: Vec<SourceSnapshot>,
    /// All continuous models, Continuous Queries included, with their
    /// configuration properties
    pub continuous_models: Vec<ContinuousModelSnapshot>,
    /// All reaction components with their configuration properties
    pub reactions: Vec<ReactionSnapshot>,
    /// Dependency edges between components (source→query, query→reaction)
    pub edges: Vec<GraphEdge>,
}

/// Snapshot of a source component's configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSnapshot {
    /// Source component identifier
    pub id: crate::ComponentId,
    /// Current graph-owned name, independent of the UUID.
    pub name: crate::ComponentName,
    /// The source's kind, such as `drasi.source/postgres-changes`; `None` for a
    /// component a program built without a factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Lifecycle status at the time of snapshot
    pub status: ComponentStatus,
    /// Whether the source was configured to auto-start
    pub auto_start: bool,
    /// The component's captured configuration, including secrets.
    ///
    /// For a plugin with a known construction contract, this is its
    /// authoritative persisted configuration. An arbitrary application's
    /// properties do not by themselves identify a reconstruction factory.
    /// It intentionally contains sensitive values; persist it accordingly.
    pub properties: HashMap<String, serde_json::Value>,
}

/// A continuous model's configuration and lifecycle status, not its output.
///
/// A Continuous Query's result rows are represented by
/// [`QueryResultSnapshot`](crate::graph::QueryResultSnapshot).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinuousModelSnapshot {
    /// Component identifier
    pub id: crate::ComponentId,
    /// Current graph-owned name.
    pub name: crate::ComponentName,
    /// The continuous model's kind, such as `drasi.continuous-model/query`; `None` for a
    /// component a program built without a factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Lifecycle status at the time of snapshot
    pub status: ComponentStatus,
    /// Whether the continuous model was configured to auto-start
    pub auto_start: bool,
    /// A Continuous Query's full configuration in DrasiLib's query form
    /// (query string, inputs, joins, etc.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<AssignedQueryConfig>,
    /// The component's captured configuration, including secrets.
    ///
    /// For a plugin with a known construction contract, this is its
    /// authoritative persisted configuration. It intentionally contains
    /// sensitive values; persist it accordingly.
    pub properties: HashMap<String, serde_json::Value>,
}

/// Snapshot of a reaction component's configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionSnapshot {
    /// Reaction component identifier
    pub id: crate::ComponentId,
    /// Current graph-owned name.
    pub name: crate::ComponentName,
    /// The reaction's kind, such as `drasi.reaction/http`; `None` for a
    /// component a program built without a factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Lifecycle status at the time of snapshot
    pub status: ComponentStatus,
    /// Whether the reaction was configured to auto-start
    pub auto_start: bool,
    /// The sources and continuous models this reaction reads
    pub inputs: Vec<super::ComponentReference>,
    /// The component's captured configuration, including secrets.
    ///
    /// For a plugin with a known construction contract, this is its
    /// authoritative persisted configuration. An arbitrary application's
    /// properties do not by themselves identify a reconstruction factory.
    /// It intentionally contains sensitive values; persist it accordingly.
    pub properties: HashMap<String, serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuous_model_snapshot_round_trips_settings_and_status() {
        let config = crate::Query::cypher(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .query("MATCH (n:Item) RETURN n.name AS name")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .build()
        .with_assigned_id(crate::test_fixtures::component_id(1));
        let expected = serde_json::json!({
            "id": config.id,
            "name": config.name,
            "kind": "drasi.continuous-model/query",
            "status": "Stopped",
            "auto_start": true,
            "query": config,
            "properties": {"query": "MATCH (n:Item) RETURN n.name AS name"}
        });
        let snapshot: ContinuousModelSnapshot = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(serde_json::to_value(snapshot).unwrap(), expected);
        let view = serde_json::json!({
            "id": crate::test_fixtures::component_id(2),
            "name": "view",
            "kind": "drasi.continuous-model/view",
            "status": "Running",
            "auto_start": false,
            "properties": {"stream": "out"}
        });
        let snapshot: ContinuousModelSnapshot = serde_json::from_value(view.clone()).unwrap();
        assert!(snapshot.query.is_none());
        assert_eq!(serde_json::to_value(snapshot).unwrap(), view);
    }
}
