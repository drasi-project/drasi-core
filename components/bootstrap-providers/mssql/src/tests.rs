// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_mssql_common::capture::definition;
use drasi_plugin_sdk::config::Schema;
use drasi_plugin_sdk::contracts::ComponentId;
use drasi_plugin_sdk::contracts::StreamId;
use drasi_plugin_sdk::testing::BootstrapConformance;
use drasi_plugin_sdk::ServedSource;

const SOURCE_ID: &str = "129871df-b1dc-5c0d-aaec-9da46eb3f6b8";

#[test]
fn coordinated_provider_is_paired_and_takes_no_configuration() -> Result<()> {
    drasi_plugin_sdk::__host::ExportedPlugin::new(plugin()?)?;
    let factory = coordinated_factory();
    let metadata = factory.metadata();
    assert!(metadata.source_progress);
    assert_eq!(metadata.pairing, Some(coordination::protocol()));
    assert!(
        metadata.configuration.fields.is_empty(),
        "the source owns its settings and barrier table"
    );
    assert!(factory
        .describe(&serde_json::json!({"barrierTable": "dbo.Barrier"}))
        .is_err());
    assert!(!MsSqlSnapshotFactory.metadata().source_progress);
    Ok(())
}

fn value() -> serde_json::Value {
    serde_json::json!({
        "host": "no-constructor-io", "database": "d", "user": "reader", "password": "p",
        "tables": ["dbo.Items"]
    })
}

fn request(configuration: serde_json::Value) -> Result<CreateRequest> {
    Ok(CreateRequest {
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
        id: ComponentId::try_new("c3f6a5b3-08d4-5c1f-8f61-d10a5e0de2f8")?,
        implementation: MsSqlSnapshotFactory.metadata().implementation,
        configuration_version: 1,
        scope: Some(drasi_plugin_sdk::wire::Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        configuration,
    })
}

fn served() -> Result<BootstrapSession> {
    Ok(BootstrapSession::new(
        Some(ServedSource {
            source: ComponentId::try_new(SOURCE_ID)?,
            stream: StreamId::try_new("items/out")?,
        }),
        None,
    ))
}

#[test]
fn standalone_mode_is_read_only_and_serves_its_relation_source() -> Result<()> {
    let provider = MsSqlSnapshotFactory.create(&request(value())?, &served()?, None)?;
    assert_eq!(provider.completion(), BootstrapCompletionKind::Quiescent);
    assert!(provider.recovery_reader().is_none());
    let mut barrier = value();
    barrier["barrierTable"] = serde_json::json!("dbo.Barrier");
    assert!(MsSqlSnapshotFactory
        .create(&request(barrier)?, &served()?, None)
        .is_err());
    let mut empty = value();
    empty["tables"] = serde_json::json!([]);
    assert!(MsSqlSnapshotFactory
        .create(&request(empty)?, &served()?, None)
        .is_err());
    assert!(MsSqlSnapshotFactory
        .create(&request(value())?, &BootstrapSession::default(), None)
        .is_err());
    for field in ["source", "stream"] {
        let mut retired = value();
        retired[field] = serde_json::json!(SOURCE_ID);
        assert!(
            MsSqlSnapshotFactory.describe(&retired).is_err(),
            "{field} comes from the graph relation"
        );
    }
    Ok(())
}

#[test]
fn configuration_is_flat_and_shares_the_source_settings() -> Result<()> {
    let metadata = MsSqlSnapshotFactory.metadata();
    metadata.configuration.validate(&value())?;
    let secrets: Vec<_> = metadata
        .configuration
        .fields
        .iter()
        .filter(|(_, field)| field.secret)
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(secrets, ["password"], "password is the only secret");
    let source = Schema::new(definition::options());
    let published = source.published();
    for (name, field) in &metadata.configuration.fields {
        if name == "labels" || name == "stopTimeoutMs" {
            continue;
        }
        assert_eq!(
            Some(field),
            published.fields.get(name),
            "{name} is published exactly as the source publishes it"
        );
        assert_eq!(
            definition().details().fields.get(name).map(|f| &f.default),
            source.details().fields.get(name).map(|f| &f.default),
            "{name} has the source's default"
        );
    }
    drasi_plugin_sdk::config::ensure_camel_case(&metadata.configuration)?;
    definition().validate()?;
    let mut nested = value();
    nested["tableKeys"] = serde_json::json!([{"table": "dbo.Items", "key_columns": ["id"]}]);
    assert!(
        MsSqlBootstrapConfig::from_value(&nested).is_err(),
        "the shared TableKey accepts only `keyColumns`"
    );
    nested["tableKeys"] =
        serde_json::json!([{"table": "dbo.Items", "keyColumns": ["id"], "extra": 1}]);
    assert!(
        MsSqlBootstrapConfig::from_value(&nested).is_err(),
        "nested keys are refused when unknown"
    );
    let mut retired = value();
    retired["settings"] = serde_json::json!({"connection": {}});
    assert!(MsSqlBootstrapConfig::from_value(&retired).is_err());
    let mut unknown = value();
    unknown["pasword"] = serde_json::json!("x");
    assert!(MsSqlBootstrapConfig::from_value(&unknown).is_err());
    let mut no_password = value();
    no_password.as_object_mut().unwrap().remove("password");
    assert!(
        MsSqlSnapshotFactory
            .create(&request(no_password)?, &served()?, None)
            .is_err(),
        "standalone snapshots have no activation credentials"
    );
    Ok(())
}

#[test]
fn the_labels_are_state_and_the_stop_timeout_is_runtime() {
    use drasi_plugin_sdk::contracts::FingerprintChange::{Runtime, State};
    BootstrapConformance::new(&MsSqlSnapshotFactory)
        .expect("an unpaired factory")
        .changes(
            &value(),
            &[
                ("/labels", serde_json::json!(["Items"]), State),
                ("/stopTimeoutMs", serde_json::json!(5), Runtime),
            ],
        );
}

#[test]
fn descriptions_agree_with_the_metadata() -> Result<()> {
    let coordinated = coordinated_factory();
    coordinated
        .metadata()
        .validate_description(&coordinated.describe(&serde_json::json!({}))?)?;
    let description = MsSqlSnapshotFactory.describe(&value())?;
    MsSqlSnapshotFactory
        .metadata()
        .validate_description(&description)?;
    assert_eq!(description.namespace, ElementNamespace::ServedSource);
    let provider = MsSqlSnapshotFactory.create(&request(value())?, &served()?, None)?;
    assert_eq!(provider.completion(), description.completion);
    Ok(())
}

#[test]
fn source_only_settings_are_refused_where_they_are_written() -> Result<()> {
    for (key, setting) in [
        ("barrierTable", serde_json::json!("dbo.Barrier")),
        ("startPosition", serde_json::json!("current")),
        ("pollIntervalMs", serde_json::json!(1000)),
        ("reconnectBudgetMs", serde_json::json!(0)),
        ("serverTimeZone", serde_json::json!("UTC")),
    ] {
        let mut configuration = self::value();
        configuration[key] = setting;
        let error = MsSqlSnapshotFactory
            .describe(&configuration)
            .expect_err(key);
        assert_eq!(
            drasi_plugin_sdk::contracts::ConfigurationRefusal::of(&error)
                .and_then(|refusal| refusal.field.as_deref()),
            Some(key),
            "{error:#}"
        );
        assert!(MsSqlSnapshotFactory
            .create(&request(configuration)?, &served()?, None)
            .is_err());
    }
    Ok(())
}

#[test]
fn the_read_only_snapshot_declares_independent_state() -> Result<()> {
    let metadata = MsSqlSnapshotFactory.metadata();
    assert!(metadata.independent_state);
    metadata.validate_description(&MsSqlSnapshotFactory.describe(&value())?)?;
    drasi_plugin_sdk::__host::ExportedPlugin::new(plugin()?)?;
    Ok(())
}

#[test]
fn describe_and_create_refuse_alike_naming_the_setting() -> Result<()> {
    let with = |key: &str, setting: serde_json::Value| {
        let mut configuration = value();
        configuration[key] = setting;
        configuration
    };
    let mut no_password = value();
    no_password.as_object_mut().unwrap().remove("password");
    BootstrapConformance::new(&MsSqlSnapshotFactory)?.refusals(&[
        (with("tables", serde_json::json!([])), Some("tables")),
        (
            with("stopTimeoutMs", serde_json::json!(0)),
            Some("stopTimeoutMs"),
        ),
        (with("labels", serde_json::json!([1])), Some("labels")),
        (
            with("commandTimeoutMs", serde_json::json!(0)),
            Some("commandTimeoutMs"),
        ),
        // Standalone snapshots have no activation credentials.
        (no_password, None),
    ])
}

// `snapshot` and `dropped_stream` need a SQL Server; they run in
// `tests/container.rs`.
#[test]
fn conformance() -> Result<()> {
    let suite = BootstrapConformance::new(&MsSqlSnapshotFactory)?;
    suite.declaration(&[value()])?;
    suite.relation_keys(&value())?;
    suite.session_requirements(&value())
}
