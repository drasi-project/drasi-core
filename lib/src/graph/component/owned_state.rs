// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The optional inventory of external state a kind owns: what orphan pruning
//! asks a kind whose components keep state outside DrasiLib's stores, keyed
//! by component ID. The kind is reached with the settings of one of its live
//! components, because only those settings reach the external system.

use async_trait::async_trait;
pub use drasi_contracts::{OwnedStateEntry, OwnedStateQuery};

use crate::graph::ComponentId;

/// The live component whose settings reach the external system.
#[derive(Debug, Clone)]
pub struct OwnedStateReach {
    /// The DrasiLib instance.
    pub instance_id: String,
    /// The graph.
    pub graph_id: String,
    /// The live component.
    pub component_id: ComponentId,
    /// The live component's effective configuration, as it reports it.
    pub configuration: serde_json::Value,
}

/// Lists and erases a kind's external state of components that no longer
/// exist. Both operations use only the settings in the reach and are
/// idempotent; erasing uses the kind's own erase on deletion.
#[async_trait]
pub trait OwnedStateInventory: Send + Sync {
    /// The orphaned state the reach can see: state of `query.candidates`,
    /// and, for a kind that can tell this graph's state apart, any other
    /// state of this graph not owned by `query.live`.
    async fn list(
        &self,
        reach: &OwnedStateReach,
        query: &OwnedStateQuery,
    ) -> anyhow::Result<Vec<OwnedStateEntry>>;

    /// Erases one entry `list` returned.
    async fn erase(&self, reach: &OwnedStateReach, entry: &OwnedStateEntry) -> anyhow::Result<()>;
}
