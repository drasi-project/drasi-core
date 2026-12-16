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

//! Component graph operations of [`DrasiLib`]: graph snapshots, dependency
//! lookups and removal checks.
//! `ComponentName` selectors are exact current component names; use the paired `_by_id`
//! methods for explicit [`crate::config::ComponentId`] selection.

use crate::component_graph::{ComponentNode, GraphSnapshot};
use crate::config::ComponentId;
use crate::error::Result;
use crate::lib_core::component_ops::component_error;
use crate::lib_core::DrasiLib;
use crate::ComponentName;

impl DrasiLib {
    // ============================================================================
    // Component Graph Operations
    // ============================================================================

    /// Returns a serializable snapshot of the component dependency graph.
    ///
    /// The snapshot includes the instance root node, every component node
    /// (sources, queries, reactions and other graph components) and the
    /// relationship edges in both directions; it serializes to JSON with serde.
    /// The instance root is `Running` when [`Self::is_running`] is true and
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
        self.component_graph().snapshot().await
    }

    /// Returns the components that depend on the component with this name.
    ///
    /// Dependents are the components affected if this component were removed
    /// or stopped: for example the queries that subscribe to a source, or the
    /// reactions that read a query.
    ///
    /// Returns an empty list if the component has no dependents.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no component has this name, and otherwise the errors of
    /// [`get_dependents_by_id`](Self::get_dependents_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let dependents = core.get_dependents_by_name(&drasi_lib::ComponentName::try_new("orders_db")?).await?;
    /// for dep in &dependents {
    ///     println!("  {} ({:?}) depends on orders_db", dep.id, dep.kind);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_dependents_by_name(&self, name: &ComponentName) -> Result<Vec<ComponentNode>> {
        let id = self.resolve_any_component_name(name)?;
        self.get_dependents_by_id(&id).await
    }

    /// Returns the components that depend on the component with this UUID.
    ///
    /// # Errors
    ///
    /// The errors of [`graph`](Self::graph).
    pub async fn get_dependents_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentNode>> {
        Ok(self
            .graph()
            .await?
            .get_dependents_by_id(id)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Returns the components that the component with this name depends on.
    ///
    /// Dependencies are the components it needs to function: for example the
    /// sources a query subscribes to, or the queries a reaction reads.
    ///
    /// Returns an empty list if the component has no dependencies.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no component has this name, and otherwise the errors of
    /// [`get_dependencies_by_id`](Self::get_dependencies_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let deps = core.get_dependencies_by_name(&drasi_lib::ComponentName::try_new("active_orders")?).await?;
    /// for dep in &deps {
    ///     println!("  active_orders depends on {} ({:?})", dep.id, dep.kind);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_dependencies_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<ComponentNode>> {
        let id = self.resolve_any_component_name(name)?;
        self.get_dependencies_by_id(&id).await
    }

    /// Returns the components that the component with this UUID depends on.
    ///
    /// # Errors
    ///
    /// The errors of [`graph`](Self::graph).
    pub async fn get_dependencies_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentNode>> {
        Ok(self
            .graph()
            .await?
            .get_dependencies_by_id(id)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Checks whether the component with this name can be removed without
    /// breaking its dependents.
    ///
    /// Returns `Ok(())` if it can, or [`DrasiError::Validation`](crate::DrasiError::Validation)
    /// listing the dependent component IDs if removal would break the graph.
    /// A query's own helper components do not count as dependents, nor does
    /// a host's own component (4.7), which only loses that input.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no component has this name, and otherwise the errors of
    /// [`can_remove_component_by_id`](Self::can_remove_component_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// match core.can_remove_component_by_name(&drasi_lib::ComponentName::try_new("orders_db")?).await {
    ///     Ok(()) => println!("Safe to remove"),
    ///     Err(e) => println!("Cannot remove: {}", e),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn can_remove_component_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_any_component_name(name)?;
        self.can_remove_component_by_id(&id).await
    }

    /// Checks whether the component with this UUID can be removed without
    /// breaking its dependents, with the check its removal makes.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::Validation`](crate::DrasiError::Validation) when
    /// other components depend on it,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no component has this UUID,
    /// [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if the
    /// instance is not initialized, and an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if the check fails, for example for a component of a role
    /// DrasiLib does not remove.
    pub async fn can_remove_component_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        let dependents = self
            .graph_runtime
            .removal_dependents(id)
            .map_err(|error| component_error(error, "component", id, "check_removal"))?;
        if !dependents.is_empty() {
            return Err(crate::error::DrasiError::validation(format!(
                "Cannot remove '{}': depended on by: {}",
                id,
                dependents
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
