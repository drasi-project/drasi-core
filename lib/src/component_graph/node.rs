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

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::component_events::ComponentStatus;
use crate::{graph::GraphEntityId, ComponentName, ComponentRole};

// ============================================================================
// Graph Type Definitions
// ============================================================================

/// The kind of a relationship between graph entities; each kind has a reverse.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum RelationshipKind {
    // Ownership
    /// Instance → Component
    Owns,
    /// Component → Instance
    OwnedBy,

    // Data flow
    /// Source → Query, or Query → Reaction
    Feeds,
    /// Query → Source, or Reaction → Query
    SubscribesTo,
}

impl RelationshipKind {
    /// Returns the reverse of this relationship.
    pub fn reverse(&self) -> Self {
        match self {
            RelationshipKind::Owns => RelationshipKind::OwnedBy,
            RelationshipKind::OwnedBy => RelationshipKind::Owns,
            RelationshipKind::Feeds => RelationshipKind::SubscribesTo,
            RelationshipKind::SubscribesTo => RelationshipKind::Feeds,
        }
    }
}

// ============================================================================
// Graph Node Data
// ============================================================================

/// A node in the component graph.
///
/// Contains metadata (ID, role, kind, status, properties) for each component.
/// This is an inspection value only. Runtime instances and their statuses belong
/// to the graph registry publication it was derived from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentNode {
    /// Tagged entity identity; roots and providers are not components.
    pub id: GraphEntityId,
    /// Present for graph-owned components, absent for inspection-only entities.
    pub name: Option<ComponentName>,
    /// The component's role; `None` for the instance root, which is not a
    /// component.
    pub role: Option<ComponentRole>,
    /// The component's kind, `<publisher>.<role>/<name>`; `None` for the
    /// instance root and for a component a program built without a factory.
    #[serde(default)]
    pub kind: Option<Arc<str>>,
    /// Current lifecycle status
    pub status: ComponentStatus,
    /// Optional metadata, such as `autoStart`, `query` and `error`.
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

// ============================================================================
// Serializable Graph Snapshot
// ============================================================================

/// A serializable snapshot of the whole component graph.
///
/// Used for API responses, UI visualization and debugging. It contains only
/// metadata, no runtime component instances.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphSnapshot {
    /// The instance ID (root node)
    pub instance_id: String,
    /// All nodes in the graph
    pub nodes: Vec<ComponentNode>,
    /// All edges in the graph
    pub edges: Vec<GraphEdge>,
    /// The data the graph's sources offer and its queries give, merged
    /// (labels and properties); [`crate::DrasiLib::graph`] fills it.
    #[serde(default)]
    pub schema: crate::schema::GraphSchema,
    /// The sources whose schema could not be read, each with its cause; a
    /// source here is not in `schema`. Empty when every source answered.
    #[serde(default)]
    pub schema_unavailable: Vec<SchemaUnavailable>,
}

/// A source whose schema [`crate::DrasiLib::graph`] could not read.
///
/// "No schema" is a source in [`crate::schema::GraphSchema`]'s
/// `sources_without_schema`; "could not be read" is this.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SchemaUnavailable {
    /// The source's ID.
    pub id: crate::config::ComponentId,
    /// The source's name.
    pub name: String,
    /// The cause, as text (kept when the snapshot is serialized).
    pub message: String,
    /// The cause as the error the schema read returned; downcast it to find
    /// the typed failure. Not serialized.
    #[serde(skip)]
    pub cause: Option<std::sync::Arc<anyhow::Error>>,
}

impl SchemaUnavailable {
    /// A source whose schema read failed with `cause`.
    pub fn new(id: crate::config::ComponentId, name: String, cause: anyhow::Error) -> Self {
        Self {
            id,
            name,
            message: format!("{cause:#}"),
            cause: Some(std::sync::Arc::new(cause)),
        }
    }
}

/// A directed edge of a [`GraphSnapshot`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    /// The edge's source entity.
    pub from: GraphEntityId,
    /// The edge's target entity.
    pub to: GraphEntityId,
    /// Type of relationship
    pub relationship: RelationshipKind,
}
