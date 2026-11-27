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

//! Component graph operations for DrasiLib
//!
//! Provides public API methods for querying the component dependency graph,
//! including graph snapshots, dependency lookups, and impact analysis.
//! `ComponentName` selectors are exact current component names; use the paired `_by_id`
//! methods for explicit [`crate::config::ComponentId`] selection.

use crate::component_graph::{ComponentNode, GraphSnapshot};
use crate::config::ComponentId;
use crate::error::Result;
use crate::lib_core::DrasiLib;
use crate::ComponentName;

impl DrasiLib {
    // ============================================================================
    // Component Graph Operations
    // ============================================================================

    /// Get a serializable snapshot of the full component dependency graph.
    ///
    /// The snapshot includes the instance root node, all component nodes
    /// (sources, queries, reactions), and all bidirectional relationship edges.
    /// The returned `GraphSnapshot` is serializable to JSON via serde.
    /// The instance root is Running when [`Self::is_running`] is true and
    /// Stopped otherwise. Component failures and readiness remain separate.
    ///
    /// This method does NOT require the server to be initialized or running.
    /// The graph is available immediately after construction.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let snapshot = core.get_graph().await?;
    /// println!("Instance: {}", snapshot.instance_id);
    /// println!("Components: {}", snapshot.nodes.len());
    /// println!("Relationships: {}", snapshot.edges.len());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_graph(&self) -> Result<GraphSnapshot> {
        Ok(self.component_graph().snapshot().await?)
    }

    /// Get all components that depend on the given component.
    ///
    /// "Dependents" are components that would be affected if this component
    /// were removed or stopped. For example, queries that subscribe to a source,
    /// or reactions that subscribe to a query.
    ///
    /// Returns an empty list if the component has no dependents.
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

    /// Get dependent components for an immutable component UUID.
    pub async fn get_dependents_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentNode>> {
        Ok(self
            .get_graph()
            .await?
            .get_dependents_by_id(id)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Get all components that the given component depends on.
    ///
    /// "Dependencies" are components that this component needs to function.
    /// For example, the sources that a query subscribes to, or the queries
    /// that a reaction subscribes to.
    ///
    /// Returns an empty list if the component has no dependencies.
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

    /// Get dependency components for an immutable component UUID.
    pub async fn get_dependencies_by_id(&self, id: &ComponentId) -> Result<Vec<ComponentNode>> {
        Ok(self
            .get_graph()
            .await?
            .get_dependencies_by_id(id)
            .into_iter()
            .cloned()
            .collect())
    }

    /// Check if a component can be safely removed without breaking dependents.
    ///
    /// Returns `Ok(())` if safe to remove, or `Err(DrasiError::Validation { .. })`
    /// with the list of dependent component IDs if removal would break the graph.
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

    /// Check removal safety for an immutable component UUID.
    pub async fn can_remove_component_by_id(&self, id: &ComponentId) -> Result<()> {
        let control = self.computation_control()?;
        let publication = control.registry_snapshot();
        let mut dependents = publication.desired.data_dependents(id);
        if self
            .computation_runtime
            .query_declarations_at(&publication)?
            .contains_key(id)
        {
            let owned = crate::computation::runtime::native_query::query_members(&publication, id);
            dependents.retain(|dependent| !owned.contains_key(dependent));
        }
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
mod tests {
    use crate::component_graph::ComponentKind;
    use crate::sources::tests::TestMockSource;
    use crate::test_helpers::creation::BuilderFixtures;
    use crate::{DrasiLib, Query};

    // ========================================================================
    // get_graph
    // ========================================================================

    #[tokio::test]
    async fn get_graph_empty_has_instance_root() {
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("empty-graph")
            .build()
            .await
            .unwrap();

        core.start().await.unwrap();
        let snapshot = core.get_graph().await.expect("graph snapshot");

        assert_eq!(snapshot.instance_id, "empty-graph");
        // Instance root must be present
        assert!(snapshot.nodes.iter().any(|n| n.id
            == crate::computation::v1::GraphEntityId::Instance("empty-graph".into())
            && n.kind == ComponentKind::Instance));
        // No user-added sources, queries, or reactions
        assert!(!snapshot
            .nodes
            .iter()
            .any(|n| n.kind == ComponentKind::Source));
        assert!(!snapshot
            .nodes
            .iter()
            .any(|n| n.kind == ComponentKind::Query));
        assert!(!snapshot
            .nodes
            .iter()
            .any(|n| n.kind == ComponentKind::Reaction));
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn get_graph_with_components() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("graph-test")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();

        let snapshot = core.get_graph().await.expect("graph snapshot");

        assert_eq!(snapshot.instance_id, "graph-test");
        // instance + source + query
        assert!(snapshot.nodes.len() >= 3);

        let kinds: Vec<_> = snapshot.nodes.iter().map(|n| &n.kind).collect();
        assert!(kinds.contains(&&ComponentKind::Instance));
        assert!(kinds.contains(&&ComponentKind::Source));
        assert!(kinds.contains(&&ComponentKind::Query));

        // There should be edges connecting the components
        assert!(!snapshot.edges.is_empty());
    }

    // ========================================================================
    // get_dependents
    // ========================================================================

    #[tokio::test]
    async fn get_dependents_source_with_query() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("dep-test")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();

        let dependents = core
            .get_dependents_by_name(
                &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
            )
            .await
            .unwrap();

        assert_eq!(dependents.len(), 1);
        assert_eq!(
            dependents[0].id,
            crate::computation::v1::GraphEntityId::Component(
                core.component_by_name(
                    &drasi_core_types::ComponentName::try_new("q1")
                        .expect("fixture component name")
                )
                .unwrap()
                .id()
                .clone()
            )
        );
        assert_eq!(dependents[0].kind, ComponentKind::Query);
    }

    #[tokio::test]
    async fn get_dependents_leaf_returns_empty() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("leaf-test")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();

        // q1 is a leaf — nothing depends on it
        let dependents = core
            .get_dependents_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(dependents.is_empty());
    }

    // ========================================================================
    // get_dependencies
    // ========================================================================

    #[tokio::test]
    async fn get_dependencies_query_depends_on_source() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("deps-test")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();

        let deps = core
            .get_dependencies_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .await
            .unwrap();

        assert_eq!(deps.len(), 1);
        assert_eq!(
            deps[0].id,
            crate::computation::v1::GraphEntityId::Component(
                core.component_by_name(
                    &drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name")
                )
                .unwrap()
                .id()
                .clone()
            )
        );
        assert_eq!(deps[0].kind, ComponentKind::Source);
    }

    #[tokio::test]
    async fn get_dependencies_source_has_none() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("no-deps-test")
            .with_source_fixture(source)
            .build()
            .await
            .unwrap();

        let deps = core
            .get_dependencies_by_name(
                &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(deps.is_empty());
    }

    // ========================================================================
    // can_remove_component
    // ========================================================================

    #[tokio::test]
    async fn can_remove_component_safe() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("remove-safe")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();

        // q1 is a leaf — safe to remove
        assert!(core
            .can_remove_component_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
            )
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn can_remove_component_unsafe_has_dependents() {
        let source = TestMockSource::fixture("src1", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("remove-unsafe")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src1")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();

        let source_id = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
            )
            .unwrap()
            .id()
            .to_string();
        let query_id = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .unwrap()
            .id()
            .to_string();

        // src1 has q1 depending on it — cannot remove
        let result = core
            .can_remove_component_by_name(
                &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
            )
            .await;
        assert!(result.is_err());

        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains(&source_id),
            "Error should mention the component ID"
        );
        assert!(
            err_msg.contains(&query_id),
            "Error should mention the dependent ID"
        );
    }
}
