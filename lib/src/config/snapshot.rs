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
//! **Important:** Sources and reactions are trait objects — their properties are
//! captured but they cannot be automatically deserialized back into instances.
//! The host must supply compatible plugin factories and complete construction
//! settings to reconstruct them. Properties alone do not prove an arbitrary
//! application object is reconstructible. Factory-backed native definitions
//! retain their explicit recipes in
//! [`crate::computation::v1::GraphConfigurationSnapshot`]; its
//! `reconstructible_topology` method never invents settings for opaque objects.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::component_events::ComponentStatus;
use crate::component_graph::GraphEdge;
use crate::config::schema::AssignedQueryConfig as QueryConfig;

/// An opaque ordinary constructor has not supplied real configuration yet.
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
/// and configuration properties of every source, query, and reaction.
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
    /// All query components with their full query configurations
    pub queries: Vec<QueryConfigurationSnapshot>,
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
    /// Plugin type identifier (e.g., "postgres", "http", "grpc")
    pub source_type: String,
    /// Lifecycle status at the time of snapshot
    pub status: ComponentStatus,
    /// Whether the source was configured to auto-start
    pub auto_start: bool,
    /// Configuration properties from [`crate::Source::properties()`], including secrets.
    ///
    /// For an ordinary plugin with a known construction contract, this is its
    /// authoritative persisted configuration. An arbitrary application's
    /// properties do not by themselves identify a reconstruction factory.
    /// It intentionally contains sensitive values — see the persistence contract
    /// on [`crate::Source::properties()`] for details.
    pub properties: HashMap<String, serde_json::Value>,
    /// Bootstrap provider configuration, if one is attached to this source
    pub bootstrap_provider: Option<BootstrapSnapshot>,
}

/// Snapshot of a bootstrap provider's configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapSnapshot {
    /// Bootstrap provider kind (e.g., "postgres", "scriptfile", "noop")
    pub kind: String,
    /// Configuration properties for the bootstrap provider, including secrets.
    pub properties: HashMap<String, serde_json::Value>,
}

/// A query's configuration and lifecycle status, not its result rows.
///
/// Result rows are represented by
/// [`QueryResultSnapshot`](crate::computation::v1::QueryResultSnapshot).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryConfigurationSnapshot {
    /// Query component identifier
    pub id: crate::ComponentId,
    /// Current graph-owned name.
    pub name: crate::ComponentName,
    /// Full query configuration (query string, source subscriptions, joins, etc.)
    pub config: QueryConfig,
    /// Lifecycle status at the time of snapshot
    pub status: ComponentStatus,
}

/// Snapshot of a reaction component's configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionSnapshot {
    /// Reaction component identifier
    pub id: crate::ComponentId,
    /// Current graph-owned name.
    pub name: crate::ComponentName,
    /// Plugin type identifier (e.g., "log", "http", "grpc")
    pub reaction_type: String,
    /// Lifecycle status at the time of snapshot
    pub status: ComponentStatus,
    /// Whether the reaction was configured to auto-start
    pub auto_start: bool,
    /// Query IDs this reaction subscribes to
    pub queries: Vec<super::ComponentReference>,
    /// Configuration properties from [`crate::Reaction::properties()`], including secrets.
    ///
    /// For an ordinary plugin with a known construction contract, this is its
    /// authoritative persisted configuration. An arbitrary application's
    /// properties do not by themselves identify a reconstruction factory.
    /// It intentionally contains sensitive values — see the persistence contract
    /// on [`crate::Reaction::properties()`] for details.
    pub properties: HashMap<String, serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_configuration_snapshot_round_trips_settings_and_status() {
        let config = crate::Query::cypher(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .query("MATCH (n:Item) RETURN n.name AS name")
        .from_input_by_name(
            drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .build()
        .unwrap()
        .with_assigned_id(crate::test_helpers::component_id(1));
        let expected = serde_json::json!({
            "id": config.id,
            "name": config.name,
            "config": config,
            "status": "Stopped"
        });
        let snapshot: QueryConfigurationSnapshot =
            serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(serde_json::to_value(snapshot).unwrap(), expected);
    }
}
