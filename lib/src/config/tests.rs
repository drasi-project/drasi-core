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
mod schema_tests {
    use super::super::schema::*;
    use serde_json::json;

    #[test]
    fn settings_use_camel_case_keys_and_refuse_old_ones() {
        let config: DrasiLibConfig = serde_json::from_value(json!({
            "priorityQueueCapacity": 5,
            "shutdownTimeoutMs": 1500,
            "queries": [{
                "name": "q",
                "query": "MATCH (n) RETURN n",
                "autoStart": false,
                "dispatchMode": "broadcast",
                "bootstrapTimeoutMs": 2500
            }]
        }))
        .unwrap();
        assert_eq!(config.priority_queue_capacity, Some(5));
        assert_eq!(config.shutdown_timeout_ms, Some(1500));
        assert!(!config.queries[0].auto_start);
        assert_eq!(config.queries[0].bootstrap_timeout_ms, 2500);
        for old in [
            json!({"priority_queue_capacity": 5}),
            json!({"shutdown_timeout_secs": 1}),
            json!({"feedback_shutdown": true}),
        ] {
            assert!(
                serde_json::from_value::<DrasiLibConfig>(old.clone()).is_err(),
                "{old}"
            );
        }
        for old in [
            json!({"auto_start": false}),
            json!({"dispatch_mode": "broadcast"}),
            json!({"bootstrapTimeoutSecs": 300}),
            json!({"joins": [{"id": "J", "keys": [], "label": "x"}]}),
        ] {
            let mut query = json!({"name": "q", "query": "MATCH (n) RETURN n"});
            query
                .as_object_mut()
                .unwrap()
                .extend(old.as_object().unwrap().clone());
            assert!(
                serde_json::from_value::<QueryConfig>(query).is_err(),
                "{old}"
            );
        }
    }

    #[test]
    fn the_default_instance_id_is_drasi_lib() {
        let config: DrasiLibConfig = serde_json::from_value(json!({})).unwrap();
        assert_eq!(config.id, "drasi-lib");
        assert_eq!(DrasiLibConfig::default().id, "drasi-lib");
    }

    #[test]
    fn feedback_shutdown_is_opt_in_and_round_trips() {
        let default = DrasiLibConfig::default();
        assert!(!default.feedback_shutdown);
        assert!(serde_json::to_value(default)
            .unwrap()
            .get("feedbackShutdown")
            .is_none());
        let enabled: DrasiLibConfig =
            serde_json::from_value(json!({"feedbackShutdown": true})).unwrap();
        assert!(enabled.feedback_shutdown);
        assert_eq!(
            serde_json::to_value(enabled).unwrap()["feedbackShutdown"],
            true
        );
    }

    #[test]
    fn lifecycle_limits_validate_and_round_trip() {
        for field in [
            "startupTimeoutMs",
            "shutdownTimeoutMs",
            "constructionTimeoutMs",
            "resourceConstructionTimeoutMs",
            "cleanupTimeoutMs",
            "activationTimeoutMs",
        ] {
            let config: DrasiLibConfig = serde_json::from_value(json!({(field): 0})).unwrap();
            assert!(config.validate().is_err(), "{field} accepted 0");
            let config: DrasiLibConfig = serde_json::from_value(json!({(field): 37})).unwrap();
            config.validate().unwrap();
            assert_eq!(serde_json::to_value(config).unwrap()[field], 37);
        }
    }

    #[test]
    fn removed_bootstrap_buffer_setting_is_rejected_and_actual_capacity_round_trips() {
        let config = crate::Query::cypher(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .with_priority_queue_capacity(17)
        .build();
        let value = serde_json::to_value(&config).unwrap();
        let restored: QueryConfig = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(restored.priority_queue_capacity, Some(17));
        assert!(value.get("bootstrapBufferSize").is_none());
        for field in ["bootstrapBufferSize", "bootstrap_buffer_size"] {
            let mut invalid = value.clone();
            invalid[field] = json!(1000);
            let error = serde_json::from_value::<QueryConfig>(invalid).unwrap_err();
            assert!(error.to_string().contains(field), "{error}");
        }
    }

    #[test]
    fn test_config_defaults() {
        let config: DrasiLibConfig = serde_json::from_value(json!({
            "id": "default-server"
        }))
        .unwrap();

        assert_eq!(config.id, "default-server");
        assert!(config.priority_queue_capacity.is_none());
        assert!(config.dispatch_buffer_capacity.is_none());
        assert!(config.queries.is_empty());
    }

    #[test]
    fn test_query_config_validation() {
        // Valid query config
        let valid_json = json!({
            "name": "test-query",
            "query": "MATCH (n) RETURN n",
            "inputs": [
                {"component": "source1", "pipeline": []},
                {"component": "source2", "pipeline": []}
            ],
            "autoStart": false
        });

        let config: Result<QueryConfig, _> = serde_json::from_value(valid_json);
        assert!(config.is_ok());

        let config = config.unwrap();
        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name")
        );
        assert_eq!(config.inputs.len(), 2);
        assert!(!config.auto_start);
        assert_eq!(config.query_language, QueryLanguage::Cypher); // default
    }

    #[test]
    fn test_query_language_default() {
        // Test that queryLanguage defaults to Cypher when not specified
        let json = json!({
            "name": "test-query",
            "query": "MATCH (n) RETURN n",
            "inputs": [
                {"component": "source1", "pipeline": []}
            ]
        });

        let config: QueryConfig = serde_json::from_value(json).unwrap();
        assert_eq!(config.query_language, QueryLanguage::Cypher);
    }

    #[test]
    fn test_query_language_explicit_cypher() {
        // Test explicit Cypher language setting
        let json = json!({
            "name": "test-query",
            "query": "MATCH (n) RETURN n",
            "queryLanguage": "cypher",
            "inputs": [
                {"component": "source1", "pipeline": []}
            ]
        });

        let config: QueryConfig = serde_json::from_value(json).unwrap();
        assert_eq!(config.query_language, QueryLanguage::Cypher);
    }

    #[test]
    fn test_query_language_explicit_gql() {
        // Test explicit GQL language setting
        let json = json!({
            "name": "test-query",
            "query": "MATCH (n:Person) RETURN n.name",
            "queryLanguage": "gql",
            "inputs": [
                {"component": "source1", "pipeline": []}
            ]
        });

        let config: QueryConfig = serde_json::from_value(json).unwrap();
        assert_eq!(config.query_language, QueryLanguage::Gql);
    }

    #[test]
    fn test_query_config_missing_required_fields() {
        // Missing query field
        let invalid_json = json!({
            "name": "test-query",
            "sources": ["source1"]
        });

        let config: Result<QueryConfig, _> = serde_json::from_value(invalid_json);
        assert!(config.is_err());
    }

    #[test]
    fn test_server_config_with_queries() {
        // Note: Sources and reactions are now instance-based and not part of config.
        // They are added to the instance as graph components.

        let mut config = DrasiLibConfig::default();

        // Add a query
        config.queries.push(QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![],
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        });

        assert_eq!(config.queries.len(), 1);
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::super::schema::*;
    use std::fs;
    use std::path::PathBuf;

    struct ConfigFile(PathBuf);
    impl ConfigFile {
        fn new() -> Self {
            let path = PathBuf::from(format!(".config-fixture-{}.yaml", uuid::Uuid::new_v4()));
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            Self(path)
        }
    }
    impl Drop for ConfigFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn test_load_config_from_file() {
        let file = ConfigFile::new();
        let config_path = &file.0;

        // Create config programmatically and serialize it
        let mut config = DrasiLibConfig {
            id: "test-server".to_string(),
            ..Default::default()
        };

        // Note: Sources are now instance-based. Only queries are stored in config.
        config.queries.push(QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![],
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        });

        // Serialize to YAML
        let yaml_str = yaml_serde::to_string(&config).unwrap();
        fs::write(config_path, yaml_str).unwrap();

        // Load and parse the config back
        let _yaml_str = fs::read_to_string(config_path).unwrap();
        // Just verify the file was written
        assert!(config_path.exists());
    }

    #[test]
    fn test_load_config_file_not_found() {
        let result = fs::read_to_string(format!(".missing-config-{}.yaml", uuid::Uuid::new_v4()));
        assert!(result.is_err());
    }

    #[test]
    fn test_load_config_invalid_yaml() {
        let file = ConfigFile::new();
        let config_path = &file.0;

        fs::write(config_path, "invalid: yaml: content:").unwrap();

        let yaml_str = fs::read_to_string(config_path).unwrap();
        let result: Result<DrasiLibConfig, _> = yaml_serde::from_str(&yaml_str);
        assert!(result.is_err());
    }

    #[test]
    fn test_save_config() {
        let file = ConfigFile::new();
        let config_path = &file.0;

        let config = DrasiLibConfig::default();

        // Save config
        let yaml_str = yaml_serde::to_string(&config).unwrap();
        fs::write(config_path, yaml_str).unwrap();

        assert!(config_path.exists());

        // Load it back and verify
        let loaded_yaml = fs::read_to_string(config_path).unwrap();
        let loaded_config: DrasiLibConfig = yaml_serde::from_str(&loaded_yaml).unwrap();

        assert_eq!(loaded_config.id, config.id);
        assert_eq!(loaded_config.queries.len(), config.queries.len());
    }

    #[test]
    fn test_config_roundtrip() {
        let file = ConfigFile::new();
        let config_path = &file.0;

        // Create a config with queries
        let mut config = DrasiLibConfig::default();
        config.queries.push(QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![],
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        });

        // Save config
        let yaml_str = yaml_serde::to_string(&config).unwrap();
        fs::write(config_path, yaml_str).unwrap();

        // Verify serialization works and file exists
        assert!(config_path.exists());
        let yaml_content = fs::read_to_string(config_path).unwrap();
        assert!(!yaml_content.is_empty());

        // Verify config
        assert_eq!(config.queries.len(), 1);
        assert!(config.queries[0].id.is_none());
        assert_eq!(
            config.queries[0].name,
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name")
        );
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::super::runtime::*;
    use super::super::schema::*;
    use crate::component_events::ComponentStatus;
    use std::collections::HashMap;

    #[test]
    fn test_query_runtime_conversion() {
        let config: QueryConfig = QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![crate::config::QueryInputConfig {
                enable_bootstrap: None,
                nodes: vec![],
                relations: vec![],
                component: crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("source1")
                        .expect("fixture component name"),
                ),
                pipeline: vec![],
                port: None,
            }],
            auto_start: false,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        };

        let config = config.with_assigned_id(crate::config::ComponentId::generate());
        let runtime = QueryRuntime::from(config.clone());
        assert_eq!(runtime.id, config.id);
        assert_eq!(runtime.query, config.query);
        assert_eq!(runtime.inputs.len(), config.inputs.len());
        matches!(runtime.status, ComponentStatus::Stopped);
    }

    #[test]
    fn test_query_runtime_conversion_with_joins() {
        let config: QueryConfig = QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new("test-query")
                .expect("fixture component name"),
            query: "MATCH (o:Order)-[:CUSTOMER]->(c:Customer) RETURN o, c".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![crate::config::QueryInputConfig {
                enable_bootstrap: None,
                nodes: vec![],
                relations: vec![],
                component: crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("source1")
                        .expect("fixture component name"),
                ),
                pipeline: vec![],
                port: None,
            }],
            auto_start: true,
            joins: Some(vec![QueryJoinConfig {
                id: "CUSTOMER".to_string(),
                keys: vec![
                    QueryJoinKeyConfig {
                        label: "Order".to_string(),
                        property: "customer_id".to_string(),
                    },
                    QueryJoinKeyConfig {
                        label: "Customer".to_string(),
                        property: "id".to_string(),
                    },
                ],
            }]),
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        };

        let config = config.with_assigned_id(crate::config::ComponentId::generate());
        let runtime = QueryRuntime::from(config.clone());
        assert_eq!(runtime.id, config.id);
        assert_eq!(
            runtime.name,
            drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name")
        );
        assert!(runtime.joins.is_some());
        let joins = runtime.joins.unwrap();
        assert_eq!(joins.len(), 1);
        assert_eq!(joins[0].id, "CUSTOMER");
    }

    #[test]
    fn test_component_status_values() {
        // Just verify we can create the different status values
        let _starting = ComponentStatus::Starting;
        let _running = ComponentStatus::Running;
        let _stopping = ComponentStatus::Stopping;
        let _stopped = ComponentStatus::Stopped;
        let _error = ComponentStatus::Error;
    }

    #[test]
    fn test_source_runtime_creation() {
        let source_runtime = SourceRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("test_source")
                .expect("fixture component name"),
            source_type: "postgres".to_string(),
            status: ComponentStatus::Running,
            error_message: None,
            properties: HashMap::new(),
        };

        assert!(crate::config::ComponentId::try_new(source_runtime.id.as_str()).is_ok());
        assert_eq!(
            source_runtime.name,
            drasi_core_types::ComponentName::try_new("test_source")
                .expect("fixture component name")
        );
        assert_eq!(source_runtime.source_type, "postgres");
        assert!(matches!(source_runtime.status, ComponentStatus::Running));
        assert!(source_runtime.error_message.is_none());
    }

    #[test]
    fn test_source_runtime_with_error() {
        let source_runtime = SourceRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("failing_source")
                .expect("fixture component name"),
            source_type: "http".to_string(),
            status: ComponentStatus::Error,
            error_message: Some("Connection timeout".to_string()),
            properties: HashMap::new(),
        };

        assert_eq!(
            source_runtime.name,
            drasi_core_types::ComponentName::try_new("failing_source")
                .expect("fixture component name")
        );
        assert!(matches!(source_runtime.status, ComponentStatus::Error));
        assert_eq!(
            source_runtime.error_message,
            Some("Connection timeout".to_string())
        );
    }

    #[test]
    fn test_source_runtime_serialization() {
        let mut properties = HashMap::new();
        properties.insert(
            "host".to_string(),
            serde_json::Value::String("localhost".to_string()), // DevSkim: ignore DS162092
        );

        let source_runtime = SourceRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("test_source")
                .expect("fixture component name"),
            source_type: "postgres".to_string(),
            status: ComponentStatus::Running,
            error_message: None,
            properties,
        };

        let json = serde_json::to_string(&source_runtime).unwrap();
        assert!(json.contains("test_source"));
        assert!(json.contains("postgres"));
        assert!(json.contains("localhost")); // DevSkim: ignore DS162092
                                             // error_message should be skipped when None
        assert!(!json.contains("error_message"));
    }

    #[test]
    fn test_source_runtime_deserialization() {
        let json = r#"{
            "id": "00000000-0000-4000-8000-000000000001",
            "name": "test_source",
            "source_type": "mock",
            "status": "Running",
            "properties": {}
        }"#;

        let source_runtime: SourceRuntime = serde_json::from_str(json).unwrap();
        assert_eq!(
            source_runtime.id,
            drasi_core_types::ComponentId::try_new("00000000-0000-4000-8000-000000000001")
                .expect("fixture UUID")
        );
        assert_eq!(
            source_runtime.name,
            drasi_core_types::ComponentName::try_new("test_source")
                .expect("fixture component name")
        );
        assert_eq!(source_runtime.source_type, "mock");
        assert!(source_runtime.error_message.is_none());
    }

    #[test]
    fn test_reaction_runtime_creation() {
        let reaction_runtime = ReactionRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("test_reaction")
                .expect("fixture component name"),
            reaction_type: "http".to_string(),
            status: ComponentStatus::Running,
            error_message: None,
            queries: vec![
                crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("query1")
                        .expect("fixture component name"),
                ),
                crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("query2")
                        .expect("fixture component name"),
                ),
            ],
            properties: HashMap::new(),
        };

        assert!(crate::config::ComponentId::try_new(reaction_runtime.id.as_str()).is_ok());
        assert_eq!(
            reaction_runtime.name,
            drasi_core_types::ComponentName::try_new("test_reaction")
                .expect("fixture component name")
        );
        assert_eq!(reaction_runtime.reaction_type, "http");
        assert_eq!(reaction_runtime.queries.len(), 2);
        assert!(matches!(reaction_runtime.status, ComponentStatus::Running));
    }

    #[test]
    fn test_reaction_runtime_with_error() {
        let reaction_runtime = ReactionRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("failing_reaction")
                .expect("fixture component name"),
            reaction_type: "grpc".to_string(),
            status: ComponentStatus::Error,
            error_message: Some("Failed to connect to endpoint".to_string()),
            queries: vec![crate::config::ComponentReference::by_name(
                drasi_core_types::ComponentName::try_new("query1").expect("fixture component name"),
            )],
            properties: HashMap::new(),
        };

        assert!(matches!(reaction_runtime.status, ComponentStatus::Error));
        assert!(reaction_runtime.error_message.is_some());
    }

    #[test]
    fn test_reaction_runtime_serialization() {
        let mut properties = HashMap::new();
        properties.insert(
            "endpoint".to_string(),
            serde_json::Value::String("http://localhost:8080".to_string()), // DevSkim: ignore DS162092
        );

        let reaction_runtime = ReactionRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("webhook")
                .expect("fixture component name"),
            reaction_type: "http".to_string(),
            status: ComponentStatus::Stopped,
            error_message: None,
            queries: vec![crate::config::ComponentReference::by_name(
                drasi_core_types::ComponentName::try_new("orders_query")
                    .expect("fixture component name"),
            )],
            properties,
        };

        let json = serde_json::to_string(&reaction_runtime).unwrap();
        assert!(json.contains("webhook"));
        assert!(json.contains("orders_query"));
        assert!(json.contains("endpoint"));
        // error_message should be skipped when None
        assert!(!json.contains("error_message"));
    }

    #[test]
    fn test_reaction_runtime_deserialization() {
        let json = r#"{
            "id": "00000000-0000-4000-8000-000000000001",
            "name": "test_reaction",
            "reaction_type": "log",
            "status": "Stopped",
            "queries": ["q1", "q2"],
            "properties": {}
        }"#;

        let reaction_runtime: ReactionRuntime = serde_json::from_str(json).unwrap();
        assert_eq!(
            reaction_runtime.id,
            drasi_core_types::ComponentId::try_new("00000000-0000-4000-8000-000000000001")
                .expect("fixture UUID")
        );
        assert_eq!(
            reaction_runtime.name,
            drasi_core_types::ComponentName::try_new("test_reaction")
                .expect("fixture component name")
        );
        assert_eq!(reaction_runtime.reaction_type, "log");
        assert_eq!(reaction_runtime.queries.len(), 2);
    }

    #[test]
    fn test_query_runtime_serialization() {
        let query_runtime = QueryRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("test_query")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            status: ComponentStatus::Running,
            error_message: None,
            inputs: vec![],
            joins: None,
        };

        let json = serde_json::to_string(&query_runtime).unwrap();
        assert!(json.contains("test_query"));
        assert!(json.contains("MATCH (n) RETURN n"));
        // Optional fields should be skipped when None
        assert!(!json.contains("error_message"));
        assert!(!json.contains("joins"));
    }

    #[test]
    fn test_query_runtime_deserialization() {
        let json = r#"{
            "id": "00000000-0000-4000-8000-000000000001",
            "name": "test_query",
            "query": "MATCH (n) RETURN n",
            "status": "Stopped",
            "inputs": []
        }"#;

        let query_runtime: QueryRuntime = serde_json::from_str(json).unwrap();
        assert_eq!(
            query_runtime.id,
            drasi_core_types::ComponentId::try_new("00000000-0000-4000-8000-000000000001")
                .expect("fixture UUID")
        );
        assert_eq!(
            query_runtime.name,
            drasi_core_types::ComponentName::try_new("test_query").expect("fixture component name")
        );
        assert_eq!(query_runtime.query, "MATCH (n) RETURN n");
        assert!(query_runtime.error_message.is_none());
        assert!(query_runtime.joins.is_none());
    }

    #[test]
    fn test_runtime_config_from_drasi_lib_config() {
        let config = DrasiLibConfig {
            id: "test-server".to_string(),
            allow_external_component_ids: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            activation_timeout_ms: None,
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            construction_timeout_ms: None,
            resource_construction_timeout_ms: None,
            cleanup_timeout_ms: None,
            feedback_shutdown: false,
            queries: vec![QueryConfig {
                id: None,
                name: drasi_core_types::ComponentName::try_new("q1")
                    .expect("fixture component name"),
                query: "MATCH (n) RETURN n".to_string(),
                query_language: QueryLanguage::Cypher,
                middleware: vec![],
                inputs: vec![],
                auto_start: true,
                joins: None,
                enable_bootstrap: true,
                priority_queue_capacity: None,
                dispatch_buffer_capacity: None,
                dispatch_mode: None,
                storage_backend: None,
                recovery_policy: None,
                outbox_capacity: 1000,
                bootstrap_timeout_ms: 300_000,
                result: Default::default(),
                bootstrap_provider: None,
            }],
        };

        let runtime_config = RuntimeConfig::from(config.clone());
        assert_eq!(runtime_config.id, "test-server");
        assert_eq!(runtime_config.queries.len(), 1);

        // Verify defaults were applied
        assert_eq!(
            runtime_config.queries[0].priority_queue_capacity,
            Some(10000)
        );
        assert_eq!(
            runtime_config.queries[0].dispatch_buffer_capacity,
            Some(1000)
        );
    }

    #[test]
    fn test_runtime_config_applies_global_defaults() {
        let config = DrasiLibConfig {
            id: "test-server".to_string(),
            allow_external_component_ids: false,
            priority_queue_capacity: Some(50000),
            dispatch_buffer_capacity: Some(5000),
            activation_timeout_ms: None,
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            construction_timeout_ms: None,
            resource_construction_timeout_ms: None,
            cleanup_timeout_ms: None,
            feedback_shutdown: false,
            queries: vec![
                QueryConfig {
                    id: None,
                    name: drasi_core_types::ComponentName::try_new("q1")
                        .expect("fixture component name"),
                    query: "MATCH (n) RETURN n".to_string(),
                    query_language: QueryLanguage::Cypher,
                    middleware: vec![],
                    inputs: vec![],
                    auto_start: true,
                    joins: None,
                    enable_bootstrap: true,
                    priority_queue_capacity: None,
                    dispatch_buffer_capacity: None,
                    dispatch_mode: None,
                    storage_backend: None,
                    recovery_policy: None,
                    outbox_capacity: 1000,
                    bootstrap_timeout_ms: 300_000,
                    result: Default::default(),
                    bootstrap_provider: None,
                },
                QueryConfig {
                    id: None,
                    name: drasi_core_types::ComponentName::try_new("q2")
                        .expect("fixture component name"),
                    query: "MATCH (m) RETURN m".to_string(),
                    query_language: QueryLanguage::Cypher,
                    middleware: vec![],
                    inputs: vec![],
                    auto_start: true,
                    joins: None,
                    enable_bootstrap: true,
                    priority_queue_capacity: Some(100000), // Override global
                    dispatch_buffer_capacity: None,
                    dispatch_mode: None,
                    storage_backend: None,
                    recovery_policy: None,
                    outbox_capacity: 1000,
                    bootstrap_timeout_ms: 300_000,
                    result: Default::default(),
                    bootstrap_provider: None,
                },
            ],
        };

        let runtime_config = RuntimeConfig::from(config);

        // q1 should inherit global defaults
        assert_eq!(
            runtime_config.queries[0].priority_queue_capacity,
            Some(50000)
        );
        assert_eq!(
            runtime_config.queries[0].dispatch_buffer_capacity,
            Some(5000)
        );

        // q2 should keep its own priority_queue_capacity but inherit dispatch_buffer_capacity
        assert_eq!(
            runtime_config.queries[1].priority_queue_capacity,
            Some(100000)
        );
        assert_eq!(
            runtime_config.queries[1].dispatch_buffer_capacity,
            Some(5000)
        );
    }

    #[test]
    fn test_runtime_config_new_without_provider() {
        let config = DrasiLibConfig {
            id: "test-server".to_string(),
            allow_external_component_ids: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            activation_timeout_ms: None,
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            construction_timeout_ms: None,
            resource_construction_timeout_ms: None,
            cleanup_timeout_ms: None,
            feedback_shutdown: false,
            queries: vec![],
        };

        let runtime_config = RuntimeConfig::new(config, Default::default(), None);
        assert_eq!(runtime_config.id, "test-server");
    }

    #[test]
    fn test_runtime_config_debug() {
        let config = DrasiLibConfig {
            id: "debug-test".to_string(),
            allow_external_component_ids: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            activation_timeout_ms: None,
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            construction_timeout_ms: None,
            resource_construction_timeout_ms: None,
            cleanup_timeout_ms: None,
            feedback_shutdown: false,
            queries: vec![],
        };

        let runtime_config = RuntimeConfig::from(config);
        let debug_str = format!("{runtime_config:?}");
        assert!(debug_str.contains("RuntimeConfig"));
        assert!(debug_str.contains("debug-test"));
    }

    #[test]
    fn test_source_runtime_clone() {
        let source_runtime = SourceRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("cloneable")
                .expect("fixture component name"),
            source_type: "mock".to_string(),
            status: ComponentStatus::Running,
            error_message: None,
            properties: HashMap::new(),
        };

        let cloned = source_runtime.clone();
        assert_eq!(cloned.id, source_runtime.id);
        assert_eq!(cloned.source_type, source_runtime.source_type);
    }

    #[test]
    fn test_reaction_runtime_clone() {
        let reaction_runtime = ReactionRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("cloneable")
                .expect("fixture component name"),
            reaction_type: "log".to_string(),
            status: ComponentStatus::Stopped,
            error_message: None,
            queries: vec![crate::config::ComponentReference::by_name(
                drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )],
            properties: HashMap::new(),
        };

        let cloned = reaction_runtime.clone();
        assert_eq!(cloned.id, reaction_runtime.id);
        assert_eq!(cloned.queries, reaction_runtime.queries);
    }

    #[test]
    fn test_query_runtime_clone() {
        let query_runtime = QueryRuntime {
            id: crate::config::ComponentId::generate().clone(),
            name: drasi_core_types::ComponentName::try_new("cloneable")
                .expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            status: ComponentStatus::Running,
            error_message: None,
            inputs: vec![],
            joins: None,
        };

        let cloned = query_runtime.clone();
        assert_eq!(cloned.id, query_runtime.id);
        assert_eq!(cloned.query, query_runtime.query);
    }
}

#[cfg(test)]
mod dispatch_mode_tests {
    use super::super::schema::*;
    use crate::config::DispatchMode;

    #[test]
    fn test_query_config_with_dispatch_mode() {
        let yaml = r#"
            name: test_query
            query: "RETURN 1"
            inputs:
              - component: source1
                pipeline: []
            dispatchMode: broadcast
        "#;

        let config: QueryConfig = yaml_serde::from_str(yaml).unwrap();
        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("test_query").expect("fixture component name")
        );
        assert_eq!(config.dispatch_mode, Some(DispatchMode::Broadcast));
        assert_eq!(
            config.inputs[0].component.as_name().unwrap().as_str(),
            "source1"
        );
    }

    #[test]
    fn test_query_config_without_dispatch_mode() {
        let yaml = r#"
            name: test_query
            query: "RETURN 1"
            inputs:
              - component: source1
                pipeline: []
        "#;

        let config: QueryConfig = yaml_serde::from_str(yaml).unwrap();
        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("test_query").expect("fixture component name")
        );
        assert_eq!(config.dispatch_mode, None);
        assert_eq!(
            config.inputs[0].component.as_name().unwrap().as_str(),
            "source1"
        );
    }

    #[test]
    fn test_query_config_with_channel_dispatch_mode() {
        let yaml = r#"
            name: test_query
            query: "RETURN 1"
            inputs:
              - component: source1
                pipeline: []
            dispatchMode: channel
        "#;

        let config: QueryConfig = yaml_serde::from_str(yaml).unwrap();
        assert!(config.id.is_none());
        assert_eq!(
            config.name,
            drasi_core_types::ComponentName::try_new("test_query").expect("fixture component name")
        );
        assert_eq!(config.dispatch_mode, Some(DispatchMode::Channel));
        assert_eq!(
            config.inputs[0].component.as_name().unwrap().as_str(),
            "source1"
        );
    }

    #[test]
    fn test_source_subscription_preserves_declared_order() {
        let yaml = r#"
            name: ordered_query
            query: "MATCH (o:Order) RETURN o"
            inputs:
              - component: orders
                pipeline: []
              - customers
        "#;

        let config: QueryConfig = yaml_serde::from_str(yaml).unwrap();
        assert_eq!(config.inputs.len(), 2);
        assert_eq!(
            config.inputs[0].component.as_name().unwrap().as_str(),
            "orders"
        );
        assert_eq!(
            config.inputs[1].component.as_name().unwrap().as_str(),
            "customers"
        );

        let serialized = yaml_serde::to_string(&config).unwrap();
        let round_trip: QueryConfig = yaml_serde::from_str(&serialized).unwrap();
        assert_eq!(
            round_trip.inputs[0].component.as_name().unwrap().as_str(),
            "orders"
        );
        assert_eq!(
            round_trip.inputs[1].component.as_name().unwrap().as_str(),
            "customers"
        );
        let sources = serde_json::to_value(&config.inputs).unwrap();
        for source in sources.as_array().unwrap() {
            assert!(source.get("priority").is_none());
        }
    }

    #[test]
    fn test_full_config_with_mixed_query_dispatch_modes() {
        let mut config = DrasiLibConfig::default();

        // Note: Sources and reactions are now instance-based and not part of config.
        // They are added to the instance as graph components.

        let query = |name: &str, dispatch_mode| QueryConfig {
            id: None,
            name: drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
            query: "MATCH (n) RETURN n".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: vec![],
            auto_start: true,
            joins: None,
            enable_bootstrap: true,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_ms: 300_000,
            result: Default::default(),
            bootstrap_provider: None,
        };
        config
            .queries
            .push(query("channel-query", Some(DispatchMode::Channel)));
        config
            .queries
            .push(query("broadcast-query", Some(DispatchMode::Broadcast)));
        config.queries.push(query("default-query", None));

        assert_eq!(config.queries.len(), 3);
        assert_eq!(config.queries[0].dispatch_mode, Some(DispatchMode::Channel));
        assert_eq!(
            config.queries[1].dispatch_mode,
            Some(DispatchMode::Broadcast)
        );
        assert_eq!(config.queries[2].dispatch_mode, None);
    }
}

#[cfg(test)]
mod query_input_tests {
    use crate::config::{QueryConfig, QueryInputConfig, QueryResultConfig};
    use serde_json::json;

    fn expanded() -> QueryInputConfig {
        QueryInputConfig {
            enable_bootstrap: None,
            component: crate::config::ComponentReference::by_name(
                drasi_core_types::ComponentName::try_new("floor-comfort")
                    .expect("fixture component name"),
            ),
            port: Some(drasi_contracts::PortId::try_new("out").expect("fixture PortId")),
            nodes: vec!["FloorComfort".into()],
            relations: vec!["PART_OF".into()],
            pipeline: vec!["decode".into()],
        }
    }

    #[test]
    fn shorthand_and_expanded_inputs_round_trip_in_json_and_yaml() {
        let inputs = vec![
            QueryInputConfig::by_name(
                drasi_core_types::ComponentName::try_new("facilities")
                    .expect("fixture component name"),
            ),
            expanded(),
        ];
        let value = serde_json::to_value(&inputs).unwrap();
        assert_eq!(value[0], json!("facilities"));
        assert_eq!(
            value[1],
            json!({
                "component": "floor-comfort", "port": "out",
                "nodes": ["FloorComfort"], "relations": ["PART_OF"], "pipeline": ["decode"]
            })
        );
        assert_eq!(
            serde_json::from_value::<Vec<QueryInputConfig>>(value).unwrap(),
            inputs
        );

        let yaml = yaml_serde::to_string(&inputs).unwrap();
        assert_eq!(
            yaml_serde::from_str::<Vec<QueryInputConfig>>(&yaml).unwrap(),
            inputs
        );
        let parsed: Vec<QueryInputConfig> =
            yaml_serde::from_str("- facilities\n- component: floor-comfort\n  port: out\n")
                .unwrap();
        assert_eq!(
            parsed[0],
            QueryInputConfig::by_name(
                drasi_core_types::ComponentName::try_new("facilities")
                    .expect("fixture component name")
            )
        );
        assert_eq!(
            parsed[1],
            QueryInputConfig::by_name(
                drasi_core_types::ComponentName::try_new("floor-comfort")
                    .expect("fixture component name")
            )
            .with_port(drasi_contracts::PortId::try_new("out").expect("fixture PortId"))
        );
    }

    #[test]
    fn unknown_and_removed_input_fields_are_rejected() {
        for bad in [
            json!({"sourceId": "s"}),
            json!({"source_id": "s"}),
            json!({"component": "s", "extra": true}),
            json!({"port": "out"}),
            json!(7),
        ] {
            assert!(
                serde_json::from_value::<QueryInputConfig>(bad.clone()).is_err(),
                "{bad} must be rejected"
            );
        }
    }

    #[test]
    fn query_config_rejects_the_removed_sources_field_and_defaults_result() {
        let base = json!({"name": "q", "query": "MATCH (n) RETURN n"});
        let config: QueryConfig = serde_json::from_value(base.clone()).unwrap();
        assert!(config.inputs.is_empty());
        assert_eq!(config.result, QueryResultConfig::default());
        assert!(serde_json::to_value(&config)
            .unwrap()
            .get("result")
            .is_none());

        let mut retired = base.clone();
        retired["sources"] = json!(["s"]);
        assert!(serde_json::from_value::<QueryConfig>(retired).is_err());

        let mut labelled = base;
        labelled["inputs"] = json!(["s"]);
        labelled["result"] = json!({"label": "RoomComfort"});
        let config: QueryConfig = serde_json::from_value(labelled.clone()).unwrap();
        assert_eq!(config.result.label.as_deref(), Some("RoomComfort"));
        assert_eq!(
            serde_json::to_value(&config).unwrap()["result"],
            labelled["result"]
        );
        labelled["result"] = json!({"label": "x", "colour": "red"});
        assert!(serde_json::from_value::<QueryConfig>(labelled).is_err());
    }

    #[test]
    fn declarations_are_validated_before_use() {
        let mut config: QueryConfig = serde_json::from_value(
            json!({"name": "q", "query": "MATCH (n) RETURN n", "inputs": ["a"]}),
        )
        .unwrap();
        config.validate_declarations().unwrap();

        config.inputs.push(
            QueryInputConfig::by_name(
                drasi_core_types::ComponentName::try_new("a").expect("fixture component name"),
            )
            .with_port(drasi_contracts::PortId::try_new("out").expect("fixture PortId")),
        );
        assert!(config.validate_declarations().is_err(), "duplicate input");
        config.inputs.pop();

        assert!(
            drasi_core_types::ComponentName::try_new("").is_err(),
            "empty component"
        );

        assert!(
            drasi_contracts::PortId::try_new("two words").is_err(),
            "malformed port"
        );

        config.inputs.push(QueryInputConfig::by_name(
            drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        ));
        assert!(config.validate_declarations().is_err(), "self input");
        config.inputs.pop();

        config.result.label = Some(String::new());
        let error = config.validate_declarations().expect_err("empty label");
        // The query names the failure, the result's own error stays its cause.
        assert!(error.to_string().contains("Query 'q'"), "{error}");
        assert!(
            error.downcast_ref::<crate::DrasiError>().is_some(),
            "the result's typed error is kept: {error:?}"
        );
    }

    #[test]
    fn local_bootstrap_provider_requires_enabled_bootstrap() {
        let mut config: QueryConfig = serde_json::from_value(json!({
            "name": "q",
            "query": "MATCH (n) RETURN n",
            "inputs": ["a"],
            "bootstrapProvider": "snapshot-provider"
        }))
        .unwrap();
        config.validate_declarations().unwrap();
        assert_eq!(
            serde_json::to_value(&config).unwrap()["bootstrapProvider"],
            json!("snapshot-provider")
        );

        config.enable_bootstrap = false;
        assert!(
            config.validate_declarations().is_err(),
            "provider with disabled bootstrap"
        );

        config.enable_bootstrap = true;
        config.bootstrap_provider = Some(crate::config::ComponentReference::by_name(
            drasi_core_types::ComponentName::try_new("a").expect("fixture component name"),
        ));
        assert!(
            config.validate_declarations().is_err(),
            "provider is also a data input"
        );
    }
}
