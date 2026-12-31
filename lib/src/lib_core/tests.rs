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
    let result = DrasiLib::builder().with_id("test").build().await;
    assert!(result.is_ok(), "Minimal DrasiLib build should succeed");
}

#[tokio::test]
async fn test_is_running_lifecycle() {
    let core = create_test_server().await;

    assert!(
        !core.status().await.is_ok_and(|status| status.running),
        "Should not be running before start"
    );

    core.start().await.expect("Failed to start");
    assert!(
        core.status().await.expect("status").running,
        "Should be running after start"
    );

    // stop() may return errors for individual components, but the server
    // should still mark itself as stopped
    let _ = core.stop().await;
    assert!(
        !core.status().await.is_ok_and(|status| status.running),
        "Should not be running after stop"
    );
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
        !core.status().await.is_ok_and(|status| status.running),
        "Server should be stopped after stop()"
    );
}

#[tokio::test]
async fn test_get_config_returns_runtime_config() {
    let core = DrasiLib::builder()
        .with_id("config-test")
        .build()
        .await
        .expect("Failed to build");

    assert_eq!(core.id(), "config-test");
}

#[tokio::test]
async fn test_builder_returns_drasi_lib_builder() {
    let builder = DrasiLib::builder();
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

    use crate::test_fixtures::scripted::{self, REACTION, SOURCE};
    use crate::{Bootstrap, DrasiLibBuilder, Entry, Query};
    use drasi_continuous_model_query::continuous_query::ContinuousQuery;
    use drasi_scripted_components::Scripts;

    /// A source that does not start, configured with `properties`.
    fn propertied_source(properties: serde_json::Value) -> Entry {
        scripted::source(false).setting("setting", properties)
    }

    /// Adds the source `pg-source` with `properties` that name a secret and a
    /// value of the environment, and the query `q1` that reads it. The host has
    /// no secret store, so the source is not built.
    async fn add_propertied_source(core: &DrasiLib, properties: serde_json::Value) {
        core.add_source("pg-source", propertied_source(properties))
            .await
            .unwrap();
        core.add_continuous_model("q1", query("MATCH (n) RETURN n", "pg-source"))
            .await
            .unwrap();
    }

    /// Adds a reaction that does not start, configured with `properties`,
    /// reading `query`.
    async fn add_propertied_reaction(
        core: &DrasiLib,
        name: &str,
        query: &str,
        properties: serde_json::Value,
    ) {
        let entry = scripted::reaction(&[query], false).setting("setting", properties);
        scripted::declared(core, name, core.add_reaction(name, entry))
            .await
            .unwrap();
    }

    /// A Continuous Query of `source` that does not start.
    fn query(text: &str, source: &str) -> Query {
        Query::cypher(text)
            .input(source)
            .bootstrap(Bootstrap::None)
            .auto_start(false)
    }

    /// A builder of the instance `id` with the scripted components and the
    /// Continuous Query.
    fn instance(id: &str) -> DrasiLibBuilder {
        scripted::builder(&Scripts::of(id)).with_component::<ContinuousQuery>()
    }

    // -- Test helpers --

    async fn build_core_with_components() -> DrasiLib {
        // The query reads app-source; pg-source stays a standalone Source.
        let core = instance("snapshot-test")
            .with_source(
                "pg-source",
                propertied_source(serde_json::json!({"host": "localhost", "port": 5432})),
            )
            .with_source("app-source", scripted::source(true))
            .with_continuous_model("q1", query("MATCH (n:Person) RETURN n.name", "app-source"))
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

    /// The settings that DrasiLib gives back of the component `name`.
    async fn properties(core: &DrasiLib, name: &str) -> serde_json::Map<String, serde_json::Value> {
        let (_, entry) = core.component_entry(name).unwrap();
        let mut config = entry.config.unwrap_or_default();
        match config.remove("setting") {
            Some(serde_json::Value::Object(properties)) => properties,
            other => panic!("the properties of {name} are {other:?}"),
        }
    }

    /// The `autoStart` that the entry of the component `name` has.
    fn auto_start(core: &DrasiLib, name: &str) -> bool {
        let (_, entry) = core.component_entry(name).unwrap();
        entry.auto_start.unwrap_or(true)
    }

    // -- Tests --

    #[tokio::test]
    async fn snapshot_empty_instance() {
        let core = create_test_server().await;
        core.start().await.unwrap();

        let snapshot = core.graph().await.unwrap();

        assert!(snapshot.components.is_empty());
        assert!(snapshot.connections.is_empty());
        assert!(core
            .components(crate::status::ComponentFilter::all())
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn snapshot_captures_source_properties() {
        let core = build_core_with_components().await;

        let pg_source = core.component("pg-source").await.unwrap();

        assert_eq!(
            &pg_source.id,
            core.graph_control()
                .unwrap()
                .component_handle_by_name(&crate::ComponentName::try_new("pg-source").unwrap())
                .unwrap()
                .id()
        );
        assert_eq!(pg_source.kind.as_deref(), Some(SOURCE));
        assert!(!auto_start(&core, "pg-source"));
        let properties = properties(&core, "pg-source").await;
        assert_eq!(
            properties.get("host"),
            Some(&serde_json::Value::String("localhost".to_string()))
        );
        assert_eq!(properties.get("port"), Some(&serde_json::json!(5432)));
    }

    #[tokio::test]
    async fn snapshot_captures_query_config() {
        let core = build_core_with_components().await;

        let name = crate::ComponentName::try_new("q1").unwrap();
        let id = core.component("q1").await.unwrap().id;
        let (_, query) = core.component_entry("q1").unwrap();
        let query_id = query.id.clone();
        let config = query.config.unwrap_or_default();

        assert_eq!(
            &id,
            core.graph_control()
                .unwrap()
                .component_handle_by_name(&name)
                .unwrap()
                .id()
        );
        assert_eq!(query_id, Some(id));
        assert_eq!(core.component("q1").await.unwrap().name, name.as_str());
        assert_eq!(
            config.get("query"),
            Some(&serde_json::json!("MATCH (n:Person) RETURN n.name"))
        );
        let app_source = core.component("app-source").await.unwrap();
        assert_eq!(
            core.component("q1").await.unwrap().dependencies,
            vec![app_source.id]
        );
        assert!(
            serde_json::to_value(&query.inputs).unwrap() == serde_json::json!(["app-source"]),
            "Query should reference app-source"
        );
    }

    #[tokio::test]
    async fn snapshot_captures_reaction_properties() {
        let core = build_core_with_components().await;

        let reaction = core.component("http-reaction").await.unwrap();

        assert_eq!(reaction.kind.as_deref(), Some(REACTION));
        assert_eq!(
            reaction.dependencies,
            vec![core.component("q1").await.unwrap().id]
        );
        let properties = properties(&core, "http-reaction").await;
        assert_eq!(
            properties.get("base_url"),
            Some(&serde_json::Value::String(
                "https://example.com/webhook".to_string()
            ))
        );
        assert_eq!(properties.get("timeout_ms"), Some(&serde_json::json!(5000)));
    }

    #[tokio::test]
    async fn snapshot_includes_source_to_query_edge() {
        let core = build_core_with_components().await;
        let query_id = core.component("q1").await.unwrap().id;

        let snapshot = core.graph().await.unwrap();
        assert!(core
            .components(crate::status::ComponentFilter::role(
                crate::ComponentRole::ContinuousModel
            ))
            .await
            .unwrap()
            .iter()
            .any(|query| query.id == query_id));
        let connections = snapshot.connections.iter();
        let connections: Vec<_> = connections.map(ToString::to_string).collect();
        assert_eq!(
            connections,
            [
                "q1.out -> http-reaction.in: connected",
                "app-source.out -> q1.app-source: connected",
            ]
        );
        core.shutdown().await.result.unwrap();
    }

    #[tokio::test]
    async fn snapshot_captures_component_status() {
        let core = build_core_with_components().await;
        let source = core
            .graph_control()
            .unwrap()
            .component_handle_by_name(&crate::ComponentName::try_new("pg-source").unwrap())
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), source.wait_created())
            .await
            .unwrap()
            .unwrap();

        // Creation alone leaves it stopped until a lifecycle operation is requested.
        assert_eq!(
            core.component("pg-source").await.unwrap().state,
            crate::graph::LifecycleState::Stopped
        );
    }

    #[tokio::test]
    async fn snapshot_multiple_sources_and_reactions() {
        let core = instance("multi-test")
            .with_source(
                "src-a",
                propertied_source(serde_json::json!({"host": "localhost"})),
            )
            .with_source("src-b", scripted::source(true))
            .with_continuous_model("qa", query("MATCH (n:A) RETURN n", "src-b"))
            .with_continuous_model("qb", query("MATCH (n:B) RETURN n", "src-b"))
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();

        for (name, query) in [("rxn-1", "qa"), ("rxn-2", "qb")] {
            add_propertied_reaction(&core, name, query, serde_json::json!({"timeout_ms": 1})).await;
        }

        let of_role = |role| core.components(crate::status::ComponentFilter::role(role));
        let sources = of_role(crate::ComponentRole::Source).await.unwrap();
        assert_eq!(sources.len(), 2, "Should have 2 sources");

        assert_eq!(
            of_role(crate::ComponentRole::ContinuousModel)
                .await
                .unwrap()
                .len(),
            2,
            "Should have 2 queries"
        );
        assert_eq!(
            of_role(crate::ComponentRole::Reaction).await.unwrap().len(),
            2,
            "Should have 2 reactions"
        );

        // A configured graph source reports its declared properties
        assert!(
            !properties(&core, "src-a").await.is_empty(),
            "src-a should have properties"
        );
        assert!(
            sources.iter().any(|s| s.name == "src-b"),
            "src-b should be listed"
        );
    }

    #[tokio::test]
    async fn snapshot_captures_reaction_auto_start() {
        let core = build_core_with_components().await;

        // The reaction was added with auto_start=false
        assert!(
            !auto_start(&core, "http-reaction"),
            "Reaction auto_start should be captured as false"
        );
    }

    // -- Tests for raw_config preservation --

    #[tokio::test]
    async fn snapshot_preserves_secret_references_in_source_properties() {
        let raw_config = serde_json::json!({
            "host": "db.example.com",
            "port": 5432,
            "password": "${secret:DB_PASSWORD}",
            "sslMode": "${env:SSL_MODE:-prefer}"
        });

        let core = instance("raw-config-test").build().await.unwrap();
        core.start().await.unwrap();
        add_propertied_source(&core, raw_config).await;

        let src_properties = properties(&core, "pg-source").await;

        // Static values preserved
        assert_eq!(
            src_properties.get("host"),
            Some(&serde_json::json!("db.example.com"))
        );
        assert_eq!(src_properties.get("port"), Some(&serde_json::json!(5432)));

        // Secret reference preserved (not resolved to plaintext)
        assert_eq!(
            src_properties.get("password"),
            Some(&serde_json::json!("${secret:DB_PASSWORD}"))
        );

        // Environment variable reference preserved (not resolved)
        assert_eq!(
            src_properties.get("sslMode"),
            Some(&serde_json::json!("${env:SSL_MODE:-prefer}"))
        );
    }

    #[tokio::test]
    async fn snapshot_preserves_secret_references_in_reaction_properties() {
        let raw_config = serde_json::json!({
            "endpoint": "https://api.example.com/webhook",
            "apiKey": "${secret:API_KEY}",
            "retryCount": 3,
            "timeout": "${env:TIMEOUT_MS:-5000}"
        });

        // First, create a graph source so the query has something to reference
        let core = instance("raw-config-reaction-test")
            .with_source("pg-source", scripted::source(true))
            .with_continuous_model("q1", query("MATCH (n) RETURN n", "pg-source"))
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();
        add_propertied_reaction(&core, "http-reaction", "q1", raw_config).await;

        let rxn_properties = properties(&core, "http-reaction").await;

        // Secret reference preserved
        assert_eq!(
            rxn_properties.get("apiKey"),
            Some(&serde_json::json!("${secret:API_KEY}"))
        );

        // Env var reference preserved
        assert_eq!(
            rxn_properties.get("timeout"),
            Some(&serde_json::json!("${env:TIMEOUT_MS:-5000}"))
        );

        // Static values preserved
        assert_eq!(
            rxn_properties.get("endpoint"),
            Some(&serde_json::json!("https://api.example.com/webhook"))
        );
        assert_eq!(
            rxn_properties.get("retryCount"),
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

        let core = instance("camelcase-test")
            .with_source("pg-source", propertied_source(raw_config))
            .with_continuous_model("q1", query("MATCH (n) RETURN n", "pg-source"))
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();

        let src_properties = properties(&core, "pg-source").await;

        // Verify camelCase keys are preserved (not converted to snake_case)
        assert!(
            src_properties.contains_key("slotName"),
            "Should have camelCase key 'slotName', got: {:?}",
            src_properties.keys().collect::<Vec<_>>()
        );
        assert!(
            src_properties.contains_key("publicationName"),
            "Should have camelCase key 'publicationName'"
        );
        assert!(
            src_properties.contains_key("sslMode"),
            "Should have camelCase key 'sslMode'"
        );
    }

    #[tokio::test]
    async fn snapshot_mixed_config_values_roundtrip() {
        let raw_config = serde_json::json!({
            "host": "db.example.com",
            "port": 5432,
            "database": "${DB_NAME:-mydb}",
            "password": "${secret:DB_PASSWORD}",
            "sslMode": "${env:SSL_MODE:-prefer}",
            "tables": [
                { "name": "users", "keys": ["id"] },
                { "name": "orders", "keys": ["order_id"] }
            ]
        });

        let core = instance("mixed-config-test").build().await.unwrap();
        core.start().await.unwrap();
        add_propertied_source(&core, raw_config).await;

        let properties = properties(&core, "pg-source").await;

        // Serialize to JSON and back (simulates persistence roundtrip)
        let json = serde_json::to_string_pretty(&properties).expect("Should serialize to JSON");
        let restored: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&json).expect("Should deserialize from JSON");

        // All value types survive JSON roundtrip
        assert_eq!(
            restored.get("host"),
            Some(&serde_json::json!("db.example.com"))
        );
        assert_eq!(restored.get("port"), Some(&serde_json::json!(5432)));
        assert_eq!(
            restored.get("database"),
            Some(&serde_json::json!("${DB_NAME:-mydb}"))
        );
        assert_eq!(
            restored.get("password"),
            Some(&serde_json::json!("${secret:DB_PASSWORD}"))
        );
        assert_eq!(
            restored.get("sslMode"),
            Some(&serde_json::json!("${env:SSL_MODE:-prefer}"))
        );
        assert_eq!(
            restored.get("tables"),
            Some(&serde_json::json!([
                {"name": "users", "keys": ["id"]},
                {"name": "orders", "keys": ["order_id"]}
            ]))
        );
    }
}

mod lifecycle_events;
