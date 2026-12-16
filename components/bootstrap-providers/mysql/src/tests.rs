// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::contracts::{BootstrapLabels, ComponentId, StreamId};
use drasi_plugin_sdk::{__host::ExportedPlugin, wire::Scope, ServedSource};

#[test]
fn coordinated_provider_is_paired_and_takes_no_configuration() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    let factory = coordinated_factory();
    let metadata = factory.metadata();
    assert!(metadata.source_progress);
    assert_eq!(
        metadata.pairing,
        Some(coordination::protocol(
            coordination::PROTOCOL_MYSQL_COORDINATED_TRANSACTIONS
        ))
    );
    assert!(
        metadata.configuration.fields.is_empty(),
        "the source owns its settings, tables, keys, retention and identity"
    );
    metadata.validate_description(&factory.describe(&serde_json::json!({}))?)?;
    assert!(factory
        .describe(&serde_json::json!({"source": "8b637385-6167-54c4-9589-3dda2fcd1d21"}))
        .is_err());
    Ok(())
}

fn request() -> Result<CreateRequest> {
    Ok(CreateRequest {
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
        id: ComponentId::try_new("31ad5d55-58a2-52d3-a1c3-1b3ad9b2d1ed")?,
        implementation: MySqlSnapshotFactory.metadata().implementation,
        configuration_version: 1,
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        configuration: serde_json::json!({
            "host": "no-connection-at-construction", "database": "app", "user": "drasi",
            "tables": ["items", "orders"], "labels": ["items", "orders"]
        }),
    })
}

#[test]
fn standalone_snapshot_serves_its_relation_source() -> Result<()> {
    let standalone = MySqlSnapshotFactory.metadata();
    assert!(!standalone.source_progress);
    assert_eq!(standalone.pairing, None);
    assert!(standalone.configuration.fields["password"].secret);
    assert!(!standalone.configuration.fields.contains_key("source"));
    assert!(standalone.configuration.fields.contains_key("labels"));
    let request = request()?;
    let description = MySqlSnapshotFactory.describe(&request.configuration)?;
    assert_eq!(description.namespace, ElementNamespace::ServedSource);
    standalone.validate_description(&description)?;
    let session = BootstrapSession::new(
        Some(ServedSource {
            source: ComponentId::try_new("8b637385-6167-54c4-9589-3dda2fcd1d21")?,
            stream: StreamId::try_new("items/out")?,
        }),
        Some(BootstrapLabels::new(["orders"], Vec::<String>::new())?),
    );
    let provider = MySqlSnapshotFactory.create(&request, &session, None)?;
    assert_eq!(provider.completion(), description.completion);
    provider.validate_subscriber_scope("instance", "graph", &request.id)?;
    assert!(MySqlSnapshotFactory
        .create(&request, &BootstrapSession::default(), None)
        .is_err());
    Ok(())
}

#[test]
fn the_labels_are_state() {
    use drasi_plugin_sdk::contracts::FingerprintChange::State;
    drasi_plugin_sdk::testing::assert_bootstrap_changes(
        &MySqlSnapshotFactory,
        &serde_json::json!({"database": "app", "user": "drasi", "tables": ["items"]}),
        &[("/labels", serde_json::json!(["items"]), State)],
    );
}

#[test]
fn describe_names_the_refused_setting() -> Result<()> {
    for (key, value, field) in [
        ("tables", serde_json::json!([]), "tables"),
        ("startFrom", serde_json::json!("beginning"), "startFrom"),
        ("port", serde_json::json!(0), "port"),
        ("labels", serde_json::json!([1]), "labels"),
    ] {
        let mut configuration = request()?.configuration;
        configuration[key] = value;
        let error = MySqlSnapshotFactory
            .describe(&configuration)
            .expect_err("refused");
        assert_eq!(
            drasi_plugin_sdk::contracts::ConfigurationRefusal::of(&error)
                .and_then(|refusal| refusal.field.as_deref()),
            Some(field),
            "{error:#}"
        );
    }
    Ok(())
}
