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

//! Component graph operations of [`DrasiLib`]: the graph snapshot.

use crate::component_graph::GraphSnapshot;
use crate::error::Result;
use crate::lib_core::DrasiLib;

impl DrasiLib {
    // ============================================================================
    // Component Graph Operations
    // ============================================================================

    /// Returns a serializable snapshot of the component dependency graph.
    ///
    /// The snapshot includes the instance root node, every component node
    /// (sources, queries, reactions and other graph components) and the
    /// relationship edges in both directions; it serializes to JSON with serde.
    /// The instance root is `Running` when [`Self::status`] reports it running and
    /// `Stopped` otherwise; component failures and readiness are reported on
    /// the component nodes. The instance does not need to be running.
    ///
    /// # Errors
    ///
    /// Returns an error if the graph runtime is no longer available or its
    /// state cannot be read.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let snapshot = core.graph().await?;
    /// println!("Instance: {}", snapshot.instance_id);
    /// println!("Components: {}", snapshot.nodes.len());
    /// println!("Relationships: {}", snapshot.edges.len());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn graph(&self) -> Result<GraphSnapshot> {
        let mut snapshot = self.component_graph().snapshot().await?;
        let (schema, unavailable) = self.inspection.graph_schema_report().await?;
        snapshot.schema = schema;
        snapshot.schema_unavailable = unavailable;
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests;
