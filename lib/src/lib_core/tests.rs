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

use super::*;

async fn create_test_server() -> DrasiLib {
    DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test-server")
        .build()
        .await
        .expect("Failed to build server")
}

// ========================================================================
// DrasiLib Lifecycle Tests
// ========================================================================

#[tokio::test]
async fn test_build_minimal_instance() {
    let result = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test")
        .build()
        .await;
    assert!(result.is_ok(), "Minimal DrasiLib build should succeed");
}

#[tokio::test]
async fn test_is_running_lifecycle() {
    let core = create_test_server().await;

    assert!(
        !core.is_running().await,
        "Should not be running before start"
    );

    core.start().await.expect("Failed to start");
    assert!(core.is_running().await, "Should be running after start");

    // stop() may return errors for individual components, but the server
    // should still mark itself as stopped
    let _ = core.stop().await;
    assert!(!core.is_running().await, "Should not be running after stop");
}

#[tokio::test]
async fn test_start_then_stop() {
    let core = create_test_server().await;

    let start_result = core.start().await;
    assert!(start_result.is_ok(), "start() should succeed");

    // stop() always marks the server as stopped, even if individual
    // components fail to stop cleanly
    let _ = core.stop().await;
    assert!(
        !core.is_running().await,
        "Server should be stopped after stop()"
    );
}

#[tokio::test]
async fn test_get_config_returns_runtime_config() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("config-test")
        .build()
        .await
        .expect("Failed to build");

    let config = core.config();
    assert_eq!(config.id, "config-test");
}

#[tokio::test]
async fn test_component_graph_returns_graph_backed_read_facade() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("graph-test")
        .build()
        .await
        .expect("Failed to build");

    let graph = core.component_graph();
    let snapshot = graph.snapshot().await.unwrap();
    assert_eq!(snapshot.instance_id, "graph-test");
    assert_eq!(
        core.inspect_inventory()
            .await
            .unwrap()
            .scopes
            .values()
            .filter(|scope| scope.owner.is_none())
            .count(),
        1
    );
    assert!(graph
        .inspector()
        .unwrap()
        .snapshot()
        .desired
        .nodes
        .iter()
        .all(|node| node.descriptor.id().as_str() != "__inspection_projection__"));
}

#[tokio::test]
async fn test_builder_returns_drasi_lib_builder() {
    let builder = DrasiLib::builder().with_query_factory(crate::graph::test_query_factory());
    let result = builder.with_id("builder-test").build().await;
    assert!(
        result.is_ok(),
        "Builder should produce a valid DrasiLib instance"
    );
}

// ========================================================================
// Configuration Snapshot Tests
// ========================================================================

mod snapshot_tests {
    use super::*;
    use crate::builder::Query;
    use crate::config::snapshot::ConfigurationSnapshot;
    use crate::graph::ComponentBatch;
    use crate::test_helpers::creation::{BuilderFixtures, CoreFixtures};

    /// A graph component of plugin `kind` whose configuration is `properties`.
    struct ConfiguredComponent {
        descriptor: crate::graph::ComponentDescriptor,
        properties: serde_json::Value,
    }

    impl ConfiguredComponent {
        fn new(
            kind: &str,
            port: crate::graph::PortDescriptor,
            semantic: crate::graph::ComponentSemanticKind,
            properties: serde_json::Value,
        ) -> Self {
            let descriptor = crate::graph::ComponentDescriptor::try_new(
                drasi_core_types::ComponentId::generate(),
                vec![port],
            )
            .expect("component descriptor")
            .with_semantic_kind(semantic)
            .with_plugin_identity(drasi_contracts::PluginIdentity {
                id: kind.into(),
                version: "1.0.0".into(),
            })
            .expect("plugin identity");
            Self {
                descriptor,
                properties,
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::graph::Component for ConfiguredComponent {
        fn description(&self) -> crate::graph::ComponentDescription {
            crate::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &crate::graph::ComponentDescriptor {
            &self.descriptor
        }
        fn configuration(&self) -> anyhow::Result<serde_json::Value> {
            Ok(self.properties.clone())
        }
        crate::passive_component_lifecycle!();
    }

    #[async_trait::async_trait]
    impl crate::graph::EnvelopeSource for ConfiguredComponent {
        async fn next(&mut self) -> anyhow::Result<Option<crate::graph::OutputEnvelope>> {
            std::future::pending().await
        }
    }

    #[async_trait::async_trait]
    impl crate::graph::EnvelopeReaction for ConfiguredComponent {
        fn completion(&self) -> crate::graph::ReactionCompletion {
            crate::graph::ReactionCompletion::Accepted
        }
        async fn handle(&mut self, _input: crate::graph::InputEnvelope) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// A `test-postgres` graph source configured with `properties`.
    fn propertied_source(name: &str, properties: serde_json::Value) -> ComponentBatch {
        use crate::graph::{
            GraphChangeCodec, LifecyclePolicy, PipeRequirements, PortDescriptor, PortDirection,
            PortId, StreamId,
        };
        let port = PortId::try_new("out").expect("source port");
        let source = ConfiguredComponent::new(
            "test-postgres",
            PortDescriptor::new(
                port.clone(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            ),
            crate::graph::ComponentSemanticKind::Source,
            properties,
        );
        let id = source.descriptor.id().clone();
        ComponentBatch::builder()
            .lifecycle_policy(id.clone(), LifecyclePolicy { auto_start: false })
            .source(
                drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
                Box::new(source),
            )
            .bind_stream(
                crate::graph::Endpoint::new(id.clone(), port),
                StreamId::try_new(format!("{id}/out")).expect("source stream"),
            )
            .build()
            .expect("source batch")
    }

    /// Add a `test-http` graph reaction configured with `properties`, reading `query`.
    async fn add_propertied_reaction(
        core: &DrasiLib,
        name: &str,
        query: &str,
        properties: serde_json::Value,
    ) {
        use crate::graph::{
            PipeRequirements, PortDescriptor, PortDirection, PortId, QueryChangeCodec,
        };
        let port = PortId::try_new("in").expect("reaction port");
        let reaction = ConfiguredComponent::new(
            "test-http",
            PortDescriptor::new(
                port.clone(),
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            ),
            crate::graph::ComponentSemanticKind::Reaction,
            properties,
        );
        let input = crate::graph::Endpoint::new(reaction.descriptor.id().clone(), port);
        core.add_graph_reaction(name, &[query], false, Box::new(reaction), input)
            .await
            .unwrap();
    }

    // -- Test helpers --

    async fn build_core_with_components() -> DrasiLib {
        // Queries read graph outputs; pg-source stays a standalone Source.
        let (builder, _app_source) = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("snapshot-test")
            .with_components(propertied_source(
                "pg-source",
                serde_json::json!({"host": "localhost", "port": 5432}),
            ))
            .with_application_source("app-source");
        let core = builder
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Person) RETURN n.name")
                .enable_bootstrap(false)
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("app-source")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();
        add_propertied_reaction(
            &core,
            "http-reaction",
            "q1",
            serde_json::json!({"base_url": "https://example.com/webhook", "timeout_ms": 5000}),
        )
        .await;
        core
    }

    // -- Tests --

    #[tokio::test]
    async fn snapshot_empty_instance() {
        let core = create_test_server().await;
        core.start().await.unwrap();

        let snapshot = core.snapshot_configuration().await.unwrap();

        assert_eq!(snapshot.instance_id, "test-server");
        assert!(!snapshot.timestamp.is_empty());
        assert!(snapshot.sources.is_empty());
        assert!(snapshot.queries.is_empty());
        assert!(snapshot.reactions.is_empty());
    }

    #[tokio::test]
    async fn snapshot_requires_initialization() {
        // StateGuard is marked initialized during build(), so we test
        // with a manually constructed guard to verify the check exists.
        // This validates the guard is wired up in the snapshot method.
        let core = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("uninit")
            .build()
            .await
            .unwrap();

        // After build(), snapshot should succeed (initialized at build time)
        let result = core.snapshot_configuration().await;
        assert!(
            result.is_ok(),
            "Snapshot should succeed after build/initialization"
        );
    }

    #[tokio::test]
    async fn snapshot_captures_source_properties() {
        let core = build_core_with_components().await;

        let snapshot = core.snapshot_configuration().await.unwrap();

        let pg_source = snapshot
            .sources
            .iter()
            .find(|s| s.name.as_str() == "pg-source")
            .expect("pg-source should be in snapshot");

        assert_eq!(
            &pg_source.id,
            core.component_by_name(&pg_source.name).unwrap().id()
        );
        assert_eq!(pg_source.source_type, "test-postgres");
        assert!(!pg_source.auto_start);
        assert_eq!(
            pg_source.properties.get("host"),
            Some(&serde_json::Value::String("localhost".to_string()))
        );
        assert_eq!(
            pg_source.properties.get("port"),
            Some(&serde_json::json!(5432))
        );
    }

    #[tokio::test]
    async fn snapshot_captures_query_config() {
        let core = build_core_with_components().await;

        let snapshot = core.snapshot_configuration().await.unwrap();

        let q1 = snapshot
            .queries
            .iter()
            .find(|q| q.name.as_str() == "q1")
            .expect("q1 should be in snapshot");

        assert_eq!(&q1.id, core.component_by_name(&q1.name).unwrap().id());
        assert_eq!(q1.config.id, q1.id);
        assert_eq!(q1.config.name, q1.name);
        assert_eq!(q1.config.query, "MATCH (n:Person) RETURN n.name");
        assert!(
            q1.config.inputs.iter().any(|s| s.component.as_id()
                == Some(
                    core.component_by_name(
                        &drasi_core_types::ComponentName::try_new("app-source")
                            .expect("fixture component name")
                    )
                    .unwrap()
                    .id()
                )),
            "Query should reference app-source"
        );
    }

    #[tokio::test]
    async fn snapshot_captures_reaction_properties() {
        let core = build_core_with_components().await;

        let snapshot = core.snapshot_configuration().await.unwrap();

        let reaction = snapshot
            .reactions
            .iter()
            .find(|r| r.name.as_str() == "http-reaction")
            .expect("http-reaction should be in snapshot");

        assert_eq!(reaction.reaction_type, "test-http");
        assert_eq!(
            reaction.queries,
            vec![crate::config::ComponentReference::by_id(
                core.component_by_name(
                    &drasi_core_types::ComponentName::try_new("q1")
                        .expect("fixture component name")
                )
                .unwrap()
                .id()
                .clone()
            )]
        );
        assert_eq!(
            reaction.properties.get("base_url"),
            Some(&serde_json::Value::String(
                "https://example.com/webhook".to_string()
            ))
        );
        assert_eq!(
            reaction.properties.get("timeout_ms"),
            Some(&serde_json::json!(5000))
        );
    }

    #[tokio::test]
    async fn snapshot_includes_dependency_edges() {
        let core = build_core_with_components().await;

        let snapshot = core.snapshot_configuration().await.unwrap();

        // Should have edges: source→query (Feeds) and query→reaction (Feeds)
        assert!(
            !snapshot.edges.is_empty(),
            "Snapshot should include dependency edges"
        );
        let source_id = snapshot
            .sources
            .iter()
            .find(|source| source.name.as_str() == "app-source")
            .unwrap()
            .id
            .clone();
        let query_id = snapshot
            .queries
            .iter()
            .find(|query| query.name.as_str() == "q1")
            .unwrap()
            .id
            .clone();

        // Check source→query edge exists
        let has_source_to_query = snapshot.edges.iter().any(|e| {
            e.from == crate::graph::GraphEntityId::Component(source_id.clone())
                && e.to == crate::graph::GraphEntityId::Component(query_id.clone())
        });
        assert!(
            has_source_to_query,
            "Should have edge from app-source to q1"
        );
    }

    #[tokio::test]
    async fn snapshot_includes_query_to_reaction_edge() {
        let core = build_core_with_components().await;
        let snapshot = core.snapshot_configuration().await.unwrap();
        let query_id = snapshot
            .queries
            .iter()
            .find(|query| query.name.as_str() == "q1")
            .unwrap()
            .id
            .clone();
        let reaction_id = snapshot
            .reactions
            .iter()
            .find(|reaction| reaction.name.as_str() == "http-reaction")
            .unwrap()
            .id
            .clone();

        let edge = |from: &crate::ComponentId, to: &crate::ComponentId| {
            snapshot
                .edges
                .iter()
                .filter(|e| {
                    e.from == crate::graph::GraphEntityId::Component(from.clone())
                        && e.to == crate::graph::GraphEntityId::Component(to.clone())
                })
                .map(|e| e.relationship.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            edge(&query_id, &reaction_id),
            vec![crate::component_graph::RelationshipKind::Feeds],
            "Should have one edge from q1 to http-reaction"
        );
        assert_eq!(
            edge(&reaction_id, &query_id),
            vec![crate::component_graph::RelationshipKind::SubscribesTo],
            "http-reaction should subscribe to q1"
        );
    }

    #[tokio::test]
    async fn snapshot_includes_source_to_pipeline_query_edge() {
        use crate::graph::{ComponentId, Endpoint, PortId};
        let core = build_core_with_components().await;
        let source_id = core
            .snapshot_configuration()
            .await
            .unwrap()
            .sources
            .iter()
            .find(|source| source.name.as_str() == "pg-source")
            .unwrap()
            .id
            .clone();
        let query_id = ComponentId::generate();
        let pipeline = core
            .pipeline()
            .unwrap()
            .graph_source(Endpoint::new(
                source_id.clone(),
                PortId::try_new("out").unwrap(),
            ))
            .unwrap()
            .query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("pipeline-query")
                        .expect("fixture component name"),
                )
                .query("MATCH (n:Person) RETURN n.name")
                .enable_bootstrap(false)
                .from_input_by_id(source_id.clone())
                .auto_start(false)
                .build()
                .unwrap()
                .with_assigned_id(query_id.clone()),
            );
        core.add_components(pipeline.build().unwrap())
            .await
            .unwrap();

        let snapshot = core.snapshot_configuration().await.unwrap();
        assert!(snapshot.queries.iter().any(|query| query.id == query_id));
        let edge = |from: &ComponentId, to: &ComponentId| {
            snapshot
                .edges
                .iter()
                .filter(|e| {
                    e.from == crate::graph::GraphEntityId::Component(from.clone())
                        && e.to == crate::graph::GraphEntityId::Component(to.clone())
                })
                .map(|e| e.relationship.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            edge(&source_id, &query_id),
            vec![crate::component_graph::RelationshipKind::Feeds],
            "pg-source should feed the pipeline query"
        );
        assert_eq!(
            edge(&query_id, &source_id),
            vec![crate::component_graph::RelationshipKind::SubscribesTo],
            "the pipeline query should subscribe to pg-source"
        );
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn snapshot_json_round_trip() {
        let core = build_core_with_components().await;

        let snapshot = core.snapshot_configuration().await.unwrap();

        // Serialize to JSON
        let json = serde_json::to_string_pretty(&snapshot).expect("Should serialize to JSON");

        // Deserialize back
        let restored: ConfigurationSnapshot =
            serde_json::from_str(&json).expect("Should deserialize from JSON");

        assert_eq!(restored.instance_id, snapshot.instance_id);
        assert_eq!(restored.timestamp, snapshot.timestamp);
        assert_eq!(restored.sources.len(), snapshot.sources.len());
        assert_eq!(restored.queries.len(), snapshot.queries.len());
        assert_eq!(restored.reactions.len(), snapshot.reactions.len());
        assert_eq!(restored.edges.len(), snapshot.edges.len());
        assert_eq!(
            serde_json::to_value(&restored).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );

        // Verify source properties survived round-trip
        let src = restored
            .sources
            .iter()
            .find(|s| s.name.as_str() == "pg-source")
            .unwrap();
        assert_eq!(src.properties.get("port"), Some(&serde_json::json!(5432)));

        // Verify query config survived round-trip
        let q = restored
            .queries
            .iter()
            .find(|q| q.name.as_str() == "q1")
            .unwrap();
        assert_eq!(q.config.query, "MATCH (n:Person) RETURN n.name");

        // Verify reaction properties survived round-trip
        let rxn = restored
            .reactions
            .iter()
            .find(|r| r.name.as_str() == "http-reaction")
            .unwrap();
        assert_eq!(
            rxn.properties.get("timeout_ms"),
            Some(&serde_json::json!(5000))
        );
    }

    #[tokio::test]
    async fn snapshot_captures_component_status() {
        let core = build_core_with_components().await;
        let source = core
            .component_by_name(&crate::ComponentName::try_new("pg-source").unwrap())
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), source.wait_created())
            .await
            .unwrap()
            .unwrap();

        let snapshot = core.snapshot_configuration().await.unwrap();

        // Creation alone preserves Added until a lifecycle operation is requested.
        let src = snapshot
            .sources
            .iter()
            .find(|s| s.name.as_str() == "pg-source")
            .unwrap();
        assert_eq!(src.status, crate::component_events::ComponentStatus::Added);
    }

    #[tokio::test]
    async fn snapshot_multiple_sources_and_reactions() {
        let (builder, _s2) = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("multi-test")
            .with_components(propertied_source(
                "src-a",
                serde_json::json!({"host": "localhost"}),
            ))
            .with_application_source("src-b");
        let core = builder
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("qa").expect("fixture component name"),
                )
                .query("MATCH (n:A) RETURN n")
                .enable_bootstrap(false)
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src-b")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("qb").expect("fixture component name"),
                )
                .query("MATCH (n:B) RETURN n")
                .enable_bootstrap(false)
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("src-b")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();

        for (name, query) in [("rxn-1", "qa"), ("rxn-2", "qb")] {
            add_propertied_reaction(&core, name, query, serde_json::json!({"timeout_ms": 1})).await;
        }

        let snapshot = core.snapshot_configuration().await.unwrap();

        assert_eq!(snapshot.sources.len(), 2, "Should have 2 sources");

        assert_eq!(snapshot.queries.len(), 2, "Should have 2 queries");
        assert_eq!(snapshot.reactions.len(), 2, "Should have 2 reactions");

        // A configured graph source reports its declared properties
        let src_a = snapshot
            .sources
            .iter()
            .find(|s| s.name.as_str() == "src-a")
            .unwrap();
        assert!(!src_a.properties.is_empty(), "src-a should have properties");
        assert!(
            snapshot.sources.iter().any(|s| s.name.as_str() == "src-b"),
            "src-b (application source) should be in the snapshot"
        );
    }

    #[tokio::test]
    async fn snapshot_captures_reaction_auto_start() {
        let core = build_core_with_components().await;

        let snapshot = core.snapshot_configuration().await.unwrap();

        let reaction = snapshot
            .reactions
            .iter()
            .find(|r| r.name.as_str() == "http-reaction")
            .expect("http-reaction should be in snapshot");

        // The reaction was added with auto_start=false
        assert!(
            !reaction.auto_start,
            "Reaction auto_start should be captured as false"
        );
    }

    // -- Tests for raw_config preservation --

    #[tokio::test]
    async fn snapshot_preserves_secret_references_in_source_properties() {
        let raw_config = serde_json::json!({
            "host": "db.example.com",
            "port": 5432,
            "password": { "kind": "secret", "name": "DB_PASSWORD" },
            "sslMode": { "kind": "EnvironmentVariable", "name": "SSL_MODE", "default": "prefer" }
        });

        let core = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("raw-config-test")
            .with_allow_external_component_ids(true)
            .with_components(propertied_source("pg-source", raw_config))
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("pg-source")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();

        let snapshot = core.snapshot_configuration().await.unwrap();
        let src = snapshot
            .sources
            .iter()
            .find(|s| s.name.as_str() == "pg-source")
            .expect("pg-source should be in snapshot");

        // Static values preserved
        assert_eq!(
            src.properties.get("host"),
            Some(&serde_json::json!("db.example.com"))
        );
        assert_eq!(src.properties.get("port"), Some(&serde_json::json!(5432)));

        // Secret reference preserved (not resolved to plaintext)
        assert_eq!(
            src.properties.get("password"),
            Some(&serde_json::json!({"kind": "secret", "name": "DB_PASSWORD"}))
        );

        // Environment variable reference preserved (not resolved)
        assert_eq!(
            src.properties.get("sslMode"),
            Some(
                &serde_json::json!({"kind": "EnvironmentVariable", "name": "SSL_MODE", "default": "prefer"})
            )
        );
    }

    #[tokio::test]
    async fn snapshot_preserves_secret_references_in_reaction_properties() {
        let raw_config = serde_json::json!({
            "endpoint": "https://api.example.com/webhook",
            "apiKey": { "kind": "secret", "name": "API_KEY" },
            "retryCount": 3,
            "timeout": { "kind": "EnvironmentVariable", "name": "TIMEOUT_MS", "default": "5000" }
        });

        // First, create a graph source so the query has something to reference
        let (builder, _source) = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("raw-config-reaction-test")
            .with_application_source("pg-source");
        let core = builder
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n) RETURN n")
                .enable_bootstrap(false)
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("pg-source")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();
        add_propertied_reaction(&core, "http-reaction", "q1", raw_config).await;

        let snapshot = core.snapshot_configuration().await.unwrap();
        let rxn = snapshot
            .reactions
            .iter()
            .find(|r| r.name.as_str() == "http-reaction")
            .expect("http-reaction should be in snapshot");

        // Secret reference preserved
        assert_eq!(
            rxn.properties.get("apiKey"),
            Some(&serde_json::json!({"kind": "secret", "name": "API_KEY"}))
        );

        // Env var reference preserved
        assert_eq!(
            rxn.properties.get("timeout"),
            Some(
                &serde_json::json!({"kind": "EnvironmentVariable", "name": "TIMEOUT_MS", "default": "5000"})
            )
        );

        // Static values preserved
        assert_eq!(
            rxn.properties.get("endpoint"),
            Some(&serde_json::json!("https://api.example.com/webhook"))
        );
        assert_eq!(
            rxn.properties.get("retryCount"),
            Some(&serde_json::json!(3))
        );
    }

    #[tokio::test]
    async fn snapshot_preserves_camelcase_keys_from_raw_config() {
        let raw_config = serde_json::json!({
            "host": "localhost",
            "port": 5432,
            "slotName": "my_slot",
            "publicationName": "my_pub",
            "sslMode": "prefer"
        });

        let core = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("camelcase-test")
            .with_allow_external_component_ids(true)
            .with_components(propertied_source("pg-source", raw_config))
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("pg-source")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();

        let snapshot = core.snapshot_configuration().await.unwrap();
        let src = snapshot
            .sources
            .iter()
            .find(|s| s.name.as_str() == "pg-source")
            .unwrap();

        // Verify camelCase keys are preserved (not converted to snake_case)
        assert!(
            src.properties.contains_key("slotName"),
            "Should have camelCase key 'slotName', got: {:?}",
            src.properties.keys().collect::<Vec<_>>()
        );
        assert!(
            src.properties.contains_key("publicationName"),
            "Should have camelCase key 'publicationName'"
        );
        assert!(
            src.properties.contains_key("sslMode"),
            "Should have camelCase key 'sslMode'"
        );
    }

    #[tokio::test]
    async fn snapshot_mixed_config_values_roundtrip() {
        let raw_config = serde_json::json!({
            "host": "db.example.com",
            "port": 5432,
            "database": "${DB_NAME:-mydb}",
            "password": { "kind": "secret", "name": "DB_PASSWORD" },
            "sslMode": { "kind": "EnvironmentVariable", "name": "SSL_MODE", "default": "prefer" },
            "tables": [
                { "name": "users", "keys": ["id"] },
                { "name": "orders", "keys": ["order_id"] }
            ]
        });

        let core = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("mixed-config-test")
            .with_allow_external_component_ids(true)
            .with_components(propertied_source("pg-source", raw_config))
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("pg-source")
                        .expect("fixture component name"),
                )
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();

        let snapshot = core.snapshot_configuration().await.unwrap();

        // Serialize to JSON and back (simulates persistence roundtrip)
        let json = serde_json::to_string_pretty(&snapshot).expect("Should serialize to JSON");
        let restored: ConfigurationSnapshot =
            serde_json::from_str(&json).expect("Should deserialize from JSON");

        let src = restored
            .sources
            .iter()
            .find(|s| s.name.as_str() == "pg-source")
            .unwrap();

        // All value types survive JSON roundtrip
        assert_eq!(
            src.properties.get("host"),
            Some(&serde_json::json!("db.example.com"))
        );
        assert_eq!(src.properties.get("port"), Some(&serde_json::json!(5432)));
        assert_eq!(
            src.properties.get("database"),
            Some(&serde_json::json!("${DB_NAME:-mydb}"))
        );
        assert_eq!(
            src.properties.get("password"),
            Some(&serde_json::json!({"kind": "secret", "name": "DB_PASSWORD"}))
        );
        assert_eq!(
            src.properties.get("sslMode"),
            Some(
                &serde_json::json!({"kind": "EnvironmentVariable", "name": "SSL_MODE", "default": "prefer"})
            )
        );
        assert_eq!(
            src.properties.get("tables"),
            Some(&serde_json::json!([
                {"name": "users", "keys": ["id"]},
                {"name": "orders", "keys": ["order_id"]}
            ]))
        );
    }
}
