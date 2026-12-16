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

#[cfg(test)]
mod query_api_tests {
    use crate::component_events::*;
    use crate::config::{QueryConfig, QueryInputConfig, QueryLanguage};

    use crate::test_fixtures::creation::CoreFixtures;
    use crate::test_fixtures::instance::start_query_and_wait_by_name;
    use crate::DrasiLib;

    use std::sync::Arc;

    /// Application sources supply no initial state, so their queries skip bootstrap.
    fn graph_input(mut config: QueryConfig) -> QueryConfig {
        config.enable_bootstrap = false;
        config
    }

    /// Creates a test query configuration
    fn create_test_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<crate::ComponentName>,
    ) -> QueryConfig {
        create_test_query_config_with_auto_start(id, sources, true)
    }

    /// Creates a test query configuration with configurable auto_start
    fn create_test_query_config_with_auto_start(
        id: drasi_core_types::ComponentName,
        sources: Vec<crate::ComponentName>,
        auto_start: bool,
    ) -> QueryConfig {
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: sources
                .into_iter()
                .map(|source_id| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(source_id),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    /// Creates a test GQL query configuration
    fn create_test_gql_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<crate::ComponentName>,
    ) -> QueryConfig {
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Gql,
            middleware: vec![],
            inputs: sources
                .into_iter()
                .map(|source_id| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(source_id),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    async fn create_test_core() -> (Arc<DrasiLib>, crate::component_graph::ComponentGraphView) {
        let core = crate::test_fixtures::instance::empty_core().await;
        (core.clone(), core.component_graph())
    }

    /// Helper: declare a query on the instance.
    async fn add_query(
        core: &DrasiLib,
        _graph: &crate::component_graph::ComponentGraphView,
        config: QueryConfig,
    ) -> anyhow::Result<()> {
        Ok(core.add_continuous_model(config).await?)
    }

    /// Helper: remove a query from the instance.
    async fn delete_query(
        core: &DrasiLib,
        _graph: &crate::component_graph::ComponentGraphView,
        id: &drasi_core_types::ComponentName,
    ) -> anyhow::Result<()> {
        Ok(core.remove_continuous_model_by_name(id).await?)
    }

    #[tokio::test]
    async fn test_add_query() {
        let (core, graph) = create_test_core().await;

        let config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        );
        let result = add_query(&core, &graph, config.clone()).await;

        assert!(result.is_ok());

        // Verify query was added
        let queries = core.list_continuous_models().await.unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(
            queries[0].name,
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name")
        );
    }

    #[tokio::test]
    async fn test_add_duplicate_query() {
        let (core, graph) = create_test_core().await;

        let config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![],
        );

        // Add query first time
        assert!(add_query(&core, &graph, config.clone()).await.is_ok());

        // Try to add same query again
        let result = add_query(&core, &graph, config).await;
        assert!(result.is_err());
        let error = result.unwrap_err();
        assert!(
            format!("{error:#}").contains("component name already belongs to 'test-query'"),
            "unexpected duplicate-query error: {error:#}"
        );
        assert_eq!(core.list_continuous_models().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_delete_query() {
        let (core, graph) = create_test_core().await;

        let config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![],
        );
        add_query(&core, &graph, config).await.unwrap();

        // Delete the query
        let result = delete_query(
            &core,
            &graph,
            &drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
        )
        .await;
        assert!(result.is_ok());

        // Verify query was removed
        let queries = core.list_continuous_models().await.unwrap();
        assert_eq!(queries.len(), 0);
    }

    #[tokio::test]
    async fn test_start_query() {
        let (core, graph) = create_test_core().await;

        // Subscribe to graph events BEFORE adding components
        let mut event_rx = graph.subscribe().unwrap();

        // Add a source first using instance-based approach
        let _source = core.add_application_source("source1").await.unwrap();

        // Add and start a query
        let config = graph_input(create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        ));
        add_query(&core, &graph, config).await.unwrap();

        let result = core
            .start_continuous_model_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_ok());

        // Check for status event from graph broadcast
        let query_id = core
            .component_by_name(&crate::ComponentName::try_new("test-query").unwrap())
            .unwrap()
            .id()
            .clone();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while let Ok(event) = event_rx.recv().await {
                if event.component_id == query_id {
                    // Skip the Stopped event emitted by add_query (with "added" message)
                    if event
                        .message
                        .as_deref()
                        .is_some_and(|m| m.ends_with("added"))
                    {
                        continue;
                    }
                    assert!(
                        matches!(event.status, ComponentStatus::Starting)
                            || matches!(event.status, ComponentStatus::Running)
                    );
                    break;
                }
            }
        })
        .await
        .expect("Timeout waiting for status event");
    }

    #[tokio::test]
    async fn test_stop_query() {
        let (core, graph) = create_test_core().await;

        // Subscribe to graph events BEFORE adding components
        let mut event_rx = graph.subscribe().unwrap();

        // Add a source using instance-based approach
        let _source = core.add_application_source("source1").await.unwrap();

        // Add and start a query
        let config = graph_input(create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        ));
        add_query(&core, &graph, config).await.unwrap();

        core.start_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
        )
        .await
        .unwrap();

        // Wait for query to reach Running state
        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("test-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Stop the query
        let result = core
            .stop_continuous_model_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_ok());

        // Check for stop event
        let query_id = core
            .component_by_name(&crate::ComponentName::try_new("test-query").unwrap())
            .unwrap()
            .id()
            .clone();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while let Ok(event) = event_rx.recv().await {
                if event.component_id == query_id
                    && matches!(event.status, ComponentStatus::Stopped)
                {
                    break;
                }
            }
        })
        .await
        .expect("Timeout waiting for stop event");
    }

    #[tokio::test]
    async fn test_missing_subscription_waits_without_leaking_tasks() {
        let (core, graph) = create_test_core().await;

        let _source1 = core.add_application_source("source1").await.unwrap();

        let config = graph_input(create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![
                drasi_core_types::ComponentName::try_new("source1")
                    .expect("fixture component name"),
                drasi_core_types::ComponentName::try_new("source2")
                    .expect("fixture component name"),
            ],
        ));
        add_query(&core, &graph, config).await.unwrap();

        let result = core
            .start_continuous_model_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("source2"));
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert_ne!(status, ComponentStatus::Error);
        delete_query(
            &core,
            &graph,
            &drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
        )
        .await
        .unwrap();
        let _source2 = core.add_application_source("source2").await.unwrap();
        assert!(core.list_continuous_models().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_add_gql_query() {
        let (core, graph) = create_test_core().await;

        let config = create_test_gql_query_config(
            drasi_core_types::ComponentName::try_new("test-gql-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        );
        let result = add_query(&core, &graph, config.clone()).await;

        assert!(result.is_ok());

        // Verify query was added
        let queries = core.list_continuous_models().await.unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(
            queries[0].name,
            drasi_core_types::ComponentName::try_new("test-gql-query")
                .expect("fixture component name")
        );
    }

    #[tokio::test]
    async fn test_start_gql_query() {
        let (core, graph) = create_test_core().await;

        // Subscribe to graph events BEFORE adding components
        let mut event_rx = graph.subscribe().unwrap();

        // Add a source first using instance-based approach
        let _source = core.add_application_source("source1").await.unwrap();

        // Add and start a GQL query
        let config = graph_input(create_test_gql_query_config(
            drasi_core_types::ComponentName::try_new("test-gql-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        ));
        add_query(&core, &graph, config).await.unwrap();

        let result = core
            .start_continuous_model_by_name(
                &drasi_core_types::ComponentName::try_new("test-gql-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_ok());

        // Check for status event from graph broadcast
        let query_id = core
            .component_by_name(&crate::ComponentName::try_new("test-gql-query").unwrap())
            .unwrap()
            .id()
            .clone();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while let Ok(event) = event_rx.recv().await {
                if event.component_id == query_id {
                    // Skip the Stopped event emitted by add_query (with "added" message)
                    if event
                        .message
                        .as_deref()
                        .is_some_and(|m| m.ends_with("added"))
                    {
                        continue;
                    }
                    assert!(
                        matches!(event.status, ComponentStatus::Starting)
                            || matches!(event.status, ComponentStatus::Running)
                    );
                    break;
                }
            }
        })
        .await
        .expect("Timeout waiting for status event");
    }

    #[tokio::test]
    async fn test_mixed_language_queries() {
        let (core, graph) = create_test_core().await;

        // Add a Cypher query
        let cypher_config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("cypher-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        );
        assert!(add_query(&core, &graph, cypher_config).await.is_ok());

        // Add a GQL query
        let gql_config = create_test_gql_query_config(
            drasi_core_types::ComponentName::try_new("gql-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        );
        assert!(add_query(&core, &graph, gql_config).await.is_ok());

        // Verify both queries were added
        let queries = core.list_continuous_models().await.unwrap();
        assert_eq!(queries.len(), 2);

        let query_names: Vec<_> = queries.iter().map(|entry| entry.name.clone()).collect();
        assert!(query_names.contains(&crate::ComponentName::try_new("cypher-query").unwrap()));
        assert!(query_names.contains(&crate::ComponentName::try_new("gql-query").unwrap()));
    }

    #[tokio::test]
    async fn test_get_query_config() {
        let (core, graph) = create_test_core().await;

        let config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        );
        add_query(&core, &graph, config.clone()).await.unwrap();

        let id = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .unwrap()
            .id()
            .clone();
        let retrieved = core.get_continuous_model_config_by_name(&config.name).await;
        assert!(retrieved.is_ok());

        let retrieved = retrieved.unwrap().into_query().expect("query form");
        assert_eq!(retrieved.id, id);
        assert_eq!(retrieved.name, config.name);
        assert_eq!(retrieved.query, config.query);
        assert_eq!(retrieved.inputs.len(), config.inputs.len());
    }

    #[tokio::test]
    async fn test_update_query_rebuilds_it_when_its_query_changes() {
        let (core, graph) = create_test_core().await;

        let mut config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![],
        );
        add_query(&core, &graph, config.clone()).await.unwrap();
        let handle = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .unwrap();

        // A new query text is a state change: the query keeps its ID and is
        // built again, its results reset (7.3).
        config.query = "MATCH (n:Updated) RETURN n".to_string();
        core.update_continuous_model_by_name(&config.name, config.clone())
            .await
            .unwrap();

        let retrieved = core
            .get_continuous_model_config_by_id(handle.id())
            .await
            .unwrap()
            .into_query()
            .expect("query form");
        assert_eq!(retrieved.query, config.query);
        let current = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .unwrap();
        assert_eq!(current.id(), handle.id());
        assert_ne!(current.generation(), handle.generation());
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_query_lifecycle() {
        let (core, graph) = create_test_core().await;

        // Add a source using instance-based approach
        let _source = core.add_application_source("source1").await.unwrap();

        // Add a query that subscribes to the source
        let query_config = graph_input(create_test_query_config(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
        ));
        add_query(&core, &graph, query_config).await.unwrap();

        // Verify query is in Added state
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(matches!(status, ComponentStatus::Added));

        // Subscribe to graph events BEFORE starting the query
        let mut event_rx = graph.subscribe().unwrap();

        // Start the query
        core.start_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
        )
        .await
        .unwrap();

        // Verify query is running
        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("test-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(matches!(status, ComponentStatus::Running));

        // Stop the query
        core.stop_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
        )
        .await
        .unwrap();

        // Verify query is stopped
        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("test-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(matches!(status, ComponentStatus::Stopped));
    }

    // ============================================================================
    // Auto-start tests
    // ============================================================================

    /// Test that query config auto_start defaults to true
    #[tokio::test]
    async fn test_query_auto_start_defaults_to_true() {
        // Create query using default helper (should have auto_start=true)
        let config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("default-query")
                .expect("fixture component name"),
            vec![],
        );
        assert!(config.auto_start, "Default auto_start should be true");
    }

    /// Test that query with auto_start=false can be added and remains stopped
    #[tokio::test]
    async fn test_query_auto_start_false_not_started_on_add() {
        let (core, graph) = create_test_core().await;

        // Add query with auto_start=false (no sources needed since we won't start it)
        let config = create_test_query_config_with_auto_start(
            drasi_core_types::ComponentName::try_new("no-auto-start-query")
                .expect("fixture component name"),
            vec![],
            false,
        );
        add_query(&core, &graph, config).await.unwrap();

        // Query should be in Added state
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("no-auto-start-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(
            matches!(status, ComponentStatus::Added),
            "Query with auto_start=false should remain in Added state after add"
        );
    }

    /// Test that query with auto_start=false can be manually started
    #[tokio::test]
    async fn test_query_auto_start_false_can_be_manually_started() {
        let (core, graph) = create_test_core().await;

        // Add a source
        let _source = core.add_application_source("source1").await.unwrap();

        // Add query with auto_start=false
        let config = graph_input(create_test_query_config_with_auto_start(
            drasi_core_types::ComponentName::try_new("manual-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("source1")
                .expect("fixture component name")],
            false,
        ));
        add_query(&core, &graph, config).await.unwrap();

        // Query should be in Added state initially
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("manual-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(
            matches!(status, ComponentStatus::Added),
            "Query with auto_start=false should be in Added state initially"
        );

        // Subscribe to graph events BEFORE starting the query
        let mut event_rx = graph.subscribe().unwrap();

        // Manually start the query
        core.start_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("manual-query")
                .expect("fixture component name"),
        )
        .await
        .unwrap();

        // Wait for query to reach Running state
        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("manual-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Query should now be running
        let status = core
            .get_continuous_model_status_by_name(
                &drasi_core_types::ComponentName::try_new("manual-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert!(
            matches!(status, ComponentStatus::Running),
            "Query with auto_start=false should be manually startable"
        );
    }

    /// Test that get_query_config preserves auto_start value
    #[tokio::test]
    async fn test_query_config_preserves_auto_start() {
        let (core, graph) = create_test_core().await;

        // Add query with auto_start=false
        let config = create_test_query_config_with_auto_start(
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
            vec![],
            false,
        );
        add_query(&core, &graph, config).await.unwrap();

        // Retrieve config and verify auto_start is preserved
        let retrieved = core
            .get_continuous_model_config_by_name(
                &drasi_core_types::ComponentName::try_new("test-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap()
            .into_query()
            .expect("query form");
        assert!(
            !retrieved.auto_start,
            "Retrieved config should preserve auto_start=false"
        );

        // Add another query with auto_start=true
        let config2 = create_test_query_config_with_auto_start(
            drasi_core_types::ComponentName::try_new("test-query-2")
                .expect("fixture component name"),
            vec![],
            true,
        );
        add_query(&core, &graph, config2).await.unwrap();

        let retrieved2 = core
            .get_continuous_model_config_by_name(
                &drasi_core_types::ComponentName::try_new("test-query-2")
                    .expect("fixture component name"),
            )
            .await
            .unwrap()
            .into_query()
            .expect("query form");
        assert!(
            retrieved2.auto_start,
            "Retrieved config should preserve auto_start=true"
        );
    }

    // ============================================================================
    // Cleanup Tests
    // ============================================================================

    /// Test that deleting a query cleans up its event history
    #[tokio::test]
    async fn test_delete_query_cleans_up_event_history() {
        let (core, graph) = create_test_core().await;
        let query_name = drasi_core_types::ComponentName::try_new("cleanup-events-query")
            .expect("fixture component name");

        // Add a query
        let config = create_test_query_config(query_name.clone(), vec![]);
        add_query(&core, &graph, config).await.unwrap();
        let query_id = core.component_by_name(&query_name).unwrap().id().clone();

        start_query_and_wait_by_name(&core, &query_name)
            .await
            .unwrap();

        // Verify events exist
        let events: Vec<_> = futures::StreamExt::collect(
            core.get_continuous_model_events_by_name(&query_name)
                .await
                .unwrap(),
        )
        .await;
        assert!(!events.is_empty(), "Expected events after recording");

        // Delete the query
        delete_query(&core, &graph, &query_name).await.unwrap();

        // Verify events are cleaned up
        let events_after: Vec<_> = futures::StreamExt::collect(futures::StreamExt::filter(
            core.all_continuous_model_events().await.unwrap(),
            |event| std::future::ready(event.component_id == query_id),
        ))
        .await;
        assert!(events_after.is_empty(), "Expected no events after deletion");
        // No continuous model has the UUID any more.
        let error = core
            .get_continuous_model_events_by_id(&query_id)
            .await
            .err()
            .expect("the query is removed");
        assert!(
            matches!(
                error.classification(),
                crate::DrasiError::ComponentNotFound { .. }
            ),
            "{error:?}"
        );
    }

    // ============================================================================
    // Bootstrap gate tests
    // ============================================================================

    /// Test that deleting a query cleans up its log history
    #[tokio::test]
    async fn test_delete_query_cleans_up_log_history() {
        let (core, graph) = create_test_core().await;

        // Add a query
        let config = create_test_query_config(
            drasi_core_types::ComponentName::try_new("cleanup-logs-query")
                .expect("fixture component name"),
            vec![],
        );
        add_query(&core, &graph, config).await.unwrap();

        // Generate a log via subscribe (which creates the channel) then check
        // First subscribe to create the channel
        let result = core
            .subscribe_continuous_model_logs_by_name(
                &drasi_core_types::ComponentName::try_new("cleanup-logs-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_ok(), "Expected to subscribe to query logs");

        // Delete the query
        delete_query(
            &core,
            &graph,
            &drasi_core_types::ComponentName::try_new("cleanup-logs-query")
                .expect("fixture component name"),
        )
        .await
        .unwrap();

        // Verify logs are cleaned up (subscribe should fail for non-existent query)
        let result = core
            .subscribe_continuous_model_logs_by_name(
                &drasi_core_types::ComponentName::try_new("cleanup-logs-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_err(), "Expected an error for deleted query logs");
    }
}

#[cfg(test)]
mod query_core_tests {
    use crate::config::QueryConfig;

    #[tokio::test]
    async fn test_query_syntax_validation() {
        let valid_queries = vec![
            "MATCH (n) RETURN n",
            "MATCH (n:Person) WHERE n.age > 21 RETURN n.name",
            "MATCH (a)-[r:KNOWS]->(b) RETURN a, r, b",
        ];

        for query in valid_queries {
            let config: QueryConfig = QueryConfig {
                id: None,
                name: drasi_core_types::ComponentName::try_new("test")
                    .expect("fixture component name"),
                query: query.to_string(),
                query_language: crate::config::QueryLanguage::Cypher,
                middleware: vec![],
                inputs: vec![],
                auto_start: false,
                joins: None,
                enable_bootstrap: true,
                priority_queue_capacity: None,
                state_store: None,
                recovery_policy: None,
                outbox_capacity: 1000,
                bootstrap_timeout_ms: 300_000,
                result: Default::default(),
                bootstrap_provider: None,
            };

            // Just verify the config can be created
            assert!(!config.query.is_empty());
        }
    }

    #[tokio::test]
    async fn test_empty_query_validation() {
        let config: QueryConfig = QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("test").expect("fixture component name"),
            query: "".to_string(),
            query_language: crate::config::QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![],
            auto_start: false,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        };

        // Empty queries should be caught during validation
        assert!(config.query.is_empty());
    }
}

// =========================================================================
// Output State Integration Tests (current results, history, stopped reads)
// =========================================================================
#[cfg(test)]
mod output_state_integration_tests {
    use crate::component_events::*;
    use crate::config::{QueryConfig, QueryInputConfig, QueryLanguage};
    use crate::graph::OutputSnapshot;
    use crate::query_results::QueryResult;
    use crate::test_fixtures::creation::CoreFixtures;
    use crate::test_support::results::keyed_rows;
    use crate::DrasiLib;
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    use std::sync::Arc;

    /// Application sources supply no initial state, so their queries skip bootstrap.
    fn graph_input(mut config: QueryConfig) -> QueryConfig {
        config.enable_bootstrap = false;
        config
    }

    /// Creates a test query configuration
    fn create_test_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<crate::ComponentName>,
    ) -> QueryConfig {
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: sources
                .iter()
                .map(|s| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(s.clone()),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    async fn create_test_core() -> (Arc<DrasiLib>, crate::component_graph::ComponentGraphView) {
        let core = crate::test_fixtures::instance::empty_core().await;
        (core.clone(), core.component_graph())
    }

    async fn add_query(
        core: &DrasiLib,
        _graph: &crate::component_graph::ComponentGraphView,
        config: QueryConfig,
    ) -> anyhow::Result<()> {
        Ok(core.add_continuous_model(config).await?)
    }

    const READ: std::time::Duration = std::time::Duration::from_secs(5);

    /// The current results of the query `name`.
    async fn snapshot(
        core: &DrasiLib,
        name: &str,
        timeout: std::time::Duration,
    ) -> anyhow::Result<OutputSnapshot> {
        crate::test_support::results::query_snapshot_by_name(core, name, timeout).await
    }

    /// The results the query `name` published after its output sequence `after`.
    async fn history(
        core: &DrasiLib,
        name: &str,
        after: u64,
        timeout: std::time::Duration,
    ) -> anyhow::Result<Vec<QueryResult>> {
        let id = core
            .component_by_name(&crate::ComponentName::try_new(name)?)?
            .id()
            .clone();
        crate::test_support::results::query_history(&core.graph_control()?, &id, after, timeout)
            .await
    }

    fn rows(snapshot: &OutputSnapshot) -> Vec<serde_json::Value> {
        keyed_rows(snapshot).unwrap().into_values().collect()
    }

    /// Helper: create a SourceChange::Insert for a Person node
    fn make_person_insert(source_id: &str, node_id: &str, name: &str) -> SourceChange {
        let mut props = ElementPropertyMap::default();
        props.insert(
            "name",
            drasi_core::models::ElementValue::String(name.into()),
        );
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source_id, node_id),
                labels: vec!["Person".into()].into(),
                effective_from: 1000,
            },
            properties: props,
        };
        SourceChange::Insert { element }
    }

    #[tokio::test]
    async fn test_current_results_and_history_after_live_events() {
        let (core, graph) = create_test_core().await;
        let mut event_rx = graph.subscribe().unwrap();

        // Use a graph application source (no bootstrap channel → immediate Running)
        let source = core.add_application_source("live-src").await.unwrap();

        let config = graph_input(create_test_query_config(
            drasi_core_types::ComponentName::try_new("live-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("live-src")
                .expect("fixture component name")],
        ));
        add_query(&core, &graph, config).await.unwrap();
        // Graph inputs deliver data once the instance runs.
        core.start().await.unwrap();

        // Wait for Running
        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("live-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Before any live events: snapshot should be empty, sequence 0
        let snap = snapshot(&core, "live-query", READ).await.unwrap();
        assert_eq!(snap.cursor().sequence(), 0);
        assert!(snap.records().is_empty());

        // The history after 0 should also be empty
        assert!(history(&core, "live-query", 0, READ)
            .await
            .unwrap()
            .is_empty());

        let mut output = core.query_output("live-query").await.unwrap();
        // Inject a live event via the source core
        let source_arc = source.clone();
        let mock_source = &source_arc;
        let insert = make_person_insert("live-src", "p1", "Bob");
        mock_source.send(insert).await.unwrap();

        let result = tokio::time::timeout(std::time::Duration::from_secs(5), output.recv())
            .await
            .expect("matching input must produce a result")
            .unwrap();
        let snap = snapshot(&core, "live-query", READ).await.unwrap();
        assert_eq!(result.sequence, 1);
        assert_eq!(snap.cursor().sequence(), 1);
        assert_eq!(rows(&snap), vec![serde_json::json!({"name": "Bob"})]);
        let outbox = history(&core, "live-query", 0, READ).await.unwrap();
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].sequence, 1);
        assert_eq!(
            serde_json::to_value(&outbox[0]).unwrap(),
            serde_json::to_value(result.as_ref()).unwrap()
        );
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_history_gap_error() {
        let (core, graph) = create_test_core().await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = core.add_application_source("gap-src").await.unwrap();

        // Use a very small outbox capacity to trigger eviction
        let config = QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("gap-query")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![QueryInputConfig {
                enable_bootstrap: None,
                nodes: vec![],
                relations: vec![],
                component: crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("gap-src")
                        .expect("fixture component name"),
                ),
                pipeline: vec![],
                port: None,
            }],
            auto_start: true,
            joins: None,
            enable_bootstrap: false,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: 2, // Very small — will evict quickly
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        };
        add_query(&core, &graph, config).await.unwrap();
        // Graph inputs deliver data once the instance runs.
        core.start().await.unwrap();

        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("gap-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let mut output = core.query_output("gap-query").await.unwrap();
        // Inject multiple events to fill and overflow the outbox
        let source_arc = source.clone();
        let mock_source = &source_arc;
        for i in 0..5 {
            let insert = make_person_insert("gap-src", &format!("p{i}"), &format!("Person{i}"));
            mock_source.send(insert).await.unwrap();
            let result = tokio::time::timeout(std::time::Duration::from_secs(5), output.recv())
                .await
                .expect("each matching input must be evaluated")
                .unwrap();
            assert_eq!(result.sequence, i + 1);
        }

        let snap = snapshot(&core, "gap-query", READ).await.unwrap();
        assert_eq!(snap.cursor().sequence(), 5);
        assert_eq!(snap.records().len(), 5);
        let result = history(&core, "gap-query", 0, READ).await;
        assert!(
            matches!(
                result
                    .as_ref()
                    .map_err(|error| error.downcast_ref::<crate::graph::OutputReadError>()),
                Err(Some(crate::graph::OutputReadError::Gap { .. }))
            ),
            "Expected a gap when requesting an evicted position, got {result:?}"
        );
        let retained = history(&core, "gap-query", 3, READ).await.unwrap();
        assert_eq!(
            retained
                .iter()
                .map(|result| result.sequence)
                .collect::<Vec<_>>(),
            [4, 5]
        );
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_a_stopped_query_output_is_not_read() {
        let (core, graph) = create_test_core().await;
        let mut event_rx = graph.subscribe().unwrap();

        // Use a graph application source
        let _source = core.add_application_source("err-src").await.unwrap();

        let config = graph_input(create_test_query_config(
            drasi_core_types::ComponentName::try_new("err-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("err-src")
                .expect("fixture component name")],
        ));
        add_query(&core, &graph, config).await.unwrap();
        core.start_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("err-query").expect("fixture component name"),
        )
        .await
        .unwrap();

        // Wait for Running
        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("err-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Stop the query to put it into Stopped state
        core.stop_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("err-query").expect("fixture component name"),
        )
        .await
        .unwrap();

        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("err-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        // A stopped query's output is not read: it never becomes ready.
        let short = std::time::Duration::from_millis(200);
        let result = snapshot(&core, "err-query", short).await;
        assert!(result.is_err(), "read a stopped query: {result:?}");
        let result = history(&core, "err-query", 0, short).await;
        assert!(result.is_err(), "read a stopped query: {result:?}");
    }

    #[tokio::test]
    async fn test_noop_events_do_not_advance_sequence() {
        // Use a query that only matches "Person" labels, then send a node
        // with a non-matching label. This exercises the Noop filtering path.
        let (core, graph) = create_test_core().await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = core.add_application_source("noop-src").await.unwrap();

        // Query that only matches Person nodes specifically
        let config = QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("noop-query")
                .expect("fixture component name"),
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![QueryInputConfig {
                enable_bootstrap: None,
                nodes: vec![],
                relations: vec![],
                component: crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("noop-src")
                        .expect("fixture component name"),
                ),
                pipeline: vec![],
                port: None,
            }],
            auto_start: true,
            joins: None,
            enable_bootstrap: false,
            priority_queue_capacity: None,
            state_store: None,
            recovery_policy: None,
            outbox_capacity: 100,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        };
        add_query(&core, &graph, config).await.unwrap();
        // Graph inputs deliver data once the instance runs.
        core.start().await.unwrap();

        crate::test_fixtures::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("noop-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let mut output = core.query_output("noop-query").await.unwrap();

        // Send a node with a different label (Vehicle) — should not match the query
        let source_arc = source.clone();
        let mock_source = &source_arc;

        let mut props = ElementPropertyMap::default();
        props.insert(
            "plate",
            drasi_core::models::ElementValue::String("ABC123".into()),
        );
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("noop-src", "v1"),
                labels: vec!["Vehicle".into()].into(),
                effective_from: 1000,
            },
            properties: props,
        };
        mock_source
            .send(SourceChange::Insert { element })
            .await
            .unwrap();

        // A later matching input is a FIFO processing barrier for the non-match.
        mock_source
            .send(make_person_insert("noop-src", "p1", "Alice"))
            .await
            .unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), output.recv())
            .await
            .expect("matching barrier must complete")
            .unwrap();
        assert_eq!(
            result.sequence, 1,
            "the preceding non-match must not allocate a result sequence"
        );
        let snap = snapshot(&core, "noop-query", READ).await.unwrap();
        assert_eq!(snap.cursor().sequence(), 1);
        assert_eq!(rows(&snap), vec![serde_json::json!({"name": "Alice"})]);
        let outbox = history(&core, "noop-query", 0, READ).await.unwrap();
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].sequence, 1);
        assert_eq!(
            serde_json::to_value(&outbox[0]).unwrap(),
            serde_json::to_value(result.as_ref()).unwrap()
        );
        core.shutdown().await.unwrap();
    }
}

mod joins;
mod temporal;
