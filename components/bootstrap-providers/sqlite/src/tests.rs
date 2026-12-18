// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::contracts::{ComponentId, StreamId, TableKey};
use drasi_plugin_sdk::{__host::ExportedPlugin, wire::Scope, ServedSource};
use serde_json::json;

const SOURCE_ID: &str = "052ef9a0-75ff-5510-bd5a-45b21f5f6ccd";

fn session() -> Result<BootstrapSession> {
    Ok(BootstrapSession::new(
        Some(ServedSource {
            source: ComponentId::try_new(SOURCE_ID)?,
            stream: StreamId::try_new("source/out")?,
        }),
        None,
    ))
}

fn create(request: &CreateRequest) -> Result<PluginBootstrapProvider> {
    SqliteSnapshotFactory.create(request, &session()?, None)
}

fn request() -> Result<CreateRequest> {
    Ok(CreateRequest {
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
        id: ComponentId::try_new("c6de0d72-9721-581a-9dad-f91259a2ad07")?,
        implementation: SqliteSnapshotFactory.metadata().implementation,
        configuration_version: 1,
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        configuration: json!({
            "path": "a-file-that-must-not-be-opened-at-construction.db",
            "maxTables": 16,
            "maxBytes": 65536,
            "maxDurationMs": 1000,
            "outputCapacity": 1,
            "shutdownTimeoutMs": 1000
        }),
    })
}

#[test]
fn factory_is_configuration_only_and_query_scoped() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    let mut request = request()?;
    create(&request)?;
    request.scope = None;
    assert!(
        create(&request).is_err(),
        "a provider serves a scoped subscriber"
    );
    assert!(!SqliteSnapshotFactory.metadata().source_progress);
    Ok(())
}

#[test]
fn published_configuration_is_camel_case_with_the_parsed_defaults() -> Result<()> {
    let mut request = request()?;
    request.configuration = json!({
        "path": "a-file-that-must-not-be-opened-at-construction.db",
    });
    create(&request)?;
    let definition = definition();
    definition.validate()?;
    let published = SqliteSnapshotFactory.metadata().configuration;
    drasi_plugin_sdk::config::ensure_camel_case(&published)?;
    let details = definition.details();
    details.validate_schema(&published)?;
    let parsed = SqliteBootstrapConfig::from_value(&request.configuration)?;
    for (field, value) in [
        ("tables", json!(parsed.tables)),
        ("tableKeys", json!(parsed.table_keys)),
        ("maxTables", json!(parsed.max_tables.get())),
        ("maxBytes", json!(parsed.max_bytes.get())),
        ("maxDurationMs", json!(parsed.max_duration_ms.get())),
        ("outputCapacity", json!(parsed.output_capacity.get())),
        ("shutdownTimeoutMs", json!(parsed.shutdown_timeout_ms.get())),
    ] {
        assert_eq!(details.fields[field].default, Some(value), "{field}");
    }
    Ok(())
}

#[test]
fn describe_refuses_what_create_refuses_naming_the_setting() -> Result<()> {
    for (key, value, field) in [
        ("path", json!(""), Some("path")),
        ("outputCapacity", json!(1u64 << 62), Some("outputCapacity")),
        (
            "tables",
            json!(["items", "__drasi_journal"]),
            Some("tables[1]"),
        ),
        ("tables", json!(["items", "items"]), Some("tables[1]")),
        (
            "tableKeys",
            json!([{"table": "items", "keyColumns": ["id", "ID"]}]),
            Some("tableKeys[0].keyColumns"),
        ),
    ] {
        let mut configuration = request()?.configuration;
        configuration[key] = value;
        let error = SqliteSnapshotFactory
            .describe(&configuration)
            .expect_err("refused");
        assert_eq!(
            drasi_plugin_sdk::contracts::ConfigurationRefusal::of(&error)
                .and_then(|refusal| refusal.field.as_deref()),
            field,
            "{error:#}"
        );
    }
    Ok(())
}

#[test]
fn factory_rejects_unknown_options_invalid_bounds_and_absent_scope() -> Result<()> {
    for field in [
        "unknown", "scope", "source", "stream", "bounds", "nested", "snake",
    ] {
        let mut request = request()?;
        match field {
            "unknown" => request.configuration["extra"] = json!(true),
            "scope" => request.scope = None,
            // The served source and stream come from the graph relation.
            "source" => request.configuration["source"] = json!(SOURCE_ID),
            "stream" => request.configuration["stream"] = json!("source/out"),
            "bounds" => request.configuration["outputCapacity"] = json!(0),
            "nested" => request.configuration["settings"] = json!({}),
            "snake" => request.configuration["max_tables"] = json!(4),
            _ => unreachable!(),
        }
        assert!(create(&request).is_err(), "{field}");
    }
    Ok(())
}

#[test]
fn file_snapshot_declares_identities_from_its_tables_and_keys() -> Result<()> {
    let mut configuration = request()?.configuration;
    configuration["tables"] = json!(["sensors"]);
    configuration["tableKeys"] = json!([{"table": "sensors", "keyColumns": ["serial"]}]);
    let description = SqliteSnapshotFactory.describe(&configuration)?;
    assert_eq!(description.namespace, ElementNamespace::ServedSource);
    assert_eq!(description.completion, BootstrapCompletionKind::Quiescent);
    let keyed = description.identity.expect("declared identity");
    // A source with the same selection declares an equal identity; one
    // that identifies sensors by rowid does not.
    let source = drasi_sqlite_common::capture::element_identity(
        &["sensors".into()],
        &[TableKey {
            table: "sensors".into(),
            key_columns: vec!["serial".into()],
        }],
    )?;
    assert_eq!(keyed, source);
    let rowid = drasi_sqlite_common::capture::element_identity(&["sensors".into()], &[])?;
    assert_ne!(keyed, rowid);
    Ok(())
}

#[test]
fn served_source_is_required_from_the_relation() -> Result<()> {
    let request = request()?;
    assert!(SqliteSnapshotFactory
        .create(&request, &BootstrapSession::default(), None)
        .is_err());
    Ok(())
}

#[test]
fn coordinated_factory_takes_no_configuration_and_requires_its_protocol() -> Result<()> {
    let factory = coordinated_factory();
    let metadata = factory.metadata();
    assert_eq!(
        metadata.pairing,
        Some(drasi_sqlite_common::capture::coordination_protocol())
    );
    assert!(metadata.source_progress);
    assert!(metadata.configuration.fields.is_empty());
    let description = factory.describe(&json!({}))?;
    metadata.validate_description(&description)?;
    assert!(factory
        .describe(&json!({"source": SOURCE_ID, "stream": "source/out"}))
        .is_err());
    Ok(())
}

#[test]
fn the_file_and_selection_are_state_and_bounds_are_runtime() {
    use drasi_plugin_sdk::contracts::FingerprintChange::{Runtime, State};
    drasi_plugin_sdk::testing::assert_bootstrap_changes(
        &SqliteSnapshotFactory,
        &json!({"path": "app.db"}),
        &[
            ("/path", json!("other.db"), State),
            ("/tables", json!(["sensors"]), State),
            (
                "/tableKeys",
                json!([{"table": "sensors", "keyColumns": ["id"]}]),
                State,
            ),
            ("/maxTables", json!(5), Runtime),
            ("/maxBytes", json!(5), Runtime),
            ("/maxDurationMs", json!(5), Runtime),
            ("/outputCapacity", json!(5), Runtime),
            ("/shutdownTimeoutMs", json!(5), Runtime),
        ],
    );
}

async fn conformance() -> Result<()> {
    use drasi_plugin_sdk::contracts::BootstrapLabels;
    use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("app.db");
    rusqlite::Connection::open(&path)?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO items VALUES (1, 'a'), (2, 'b');
         CREATE TABLE others(id INTEGER PRIMARY KEY);
         INSERT INTO others VALUES (1);",
    )?;
    let configuration = json!({"path": path});
    let suite = BootstrapConformance::new(&SqliteSnapshotFactory)?;
    suite.declaration(&[
        configuration.clone(),
        json!({"path": path, "tables": ["items"]}),
    ])?;
    suite.refusals(&[
        (json!({"path": ""}), Some("path")),
        (
            json!({"path": path, "outputCapacity": 1u64 << 62}),
            Some("outputCapacity"),
        ),
        (
            json!({"path": path, "tables": ["items"], "tableKeys": [{"table": "others", "keyColumns": ["id"]}]}),
            Some("tableKeys[0].table"),
        ),
    ])?;
    suite.relation_keys(&configuration)?;
    suite.session_requirements(&configuration)?;
    let labels = |nodes: &[&str]| BootstrapLabels::new(nodes.iter().copied(), [""; 0]);
    suite
        .snapshot(
            configuration.clone(),
            &[
                SnapshotExpectation {
                    labels: None,
                    records: 3,
                },
                SnapshotExpectation {
                    labels: Some(labels(&["items"])?),
                    records: 2,
                },
                SnapshotExpectation {
                    labels: Some(labels(&["absent"])?),
                    records: 0,
                },
            ],
        )
        .await?;
    suite.dropped_stream(configuration, 3).await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}
