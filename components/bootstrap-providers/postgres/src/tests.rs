// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::contracts::{ComponentId, StreamId};
use drasi_plugin_sdk::{__host::ExportedPlugin, wire::Scope, ServedSource};

const SOURCE_ID: &str = "ca61606a-85bf-514b-83b4-bdf81b539289";

#[test]
fn coordinated_factories_are_paired_and_take_no_settings() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    for (factory, protocol) in [
        (
            coordinated_factory(),
            coordination::PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS,
        ),
        (
            coordinated_changes_factory(),
            coordination::PROTOCOL_POSTGRES_COORDINATED_CHANGES,
        ),
    ] {
        let metadata = factory.metadata();
        assert!(metadata.source_progress);
        assert_eq!(metadata.pairing, Some(coordination::protocol(protocol)));
        assert!(
            metadata.configuration.fields.is_empty(),
            "the source owns the settings, slot prefix and table selection"
        );
        metadata.validate_description(&factory.describe(&serde_json::json!({}))?)?;
        assert!(factory
            .describe(&serde_json::json!({"source": SOURCE_ID, "stream": "items/out"}))
            .is_err());
    }
    let standalone = PostgresSnapshotFactory.metadata().configuration;
    let secrets: Vec<_> = standalone
        .fields
        .iter()
        .filter(|(_, field)| field.secret)
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        secrets,
        ["password", "tlsClientPrivateKeyPem"],
        "only the password and the client key are secret"
    );
    Ok(())
}

fn request() -> Result<CreateRequest> {
    Ok(CreateRequest {
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
        id: ComponentId::try_new("5244cc6b-39d7-5693-be0e-6cbc7e8504ad")?,
        implementation: PostgresSnapshotFactory.metadata().implementation,
        configuration_version: 1,
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        configuration: serde_json::json!({
            "host": "must-not-connect-at-construction", "database": "db", "user": "reader",
            "tables": ["items"], "maxTables": 8, "maxProtocolBytes": 65536,
            "ioTimeoutMs": 1000, "maxDurationMs": 10000
        }),
    })
}

#[test]
fn standalone_factory_needs_no_replication_or_progress_and_is_configuration_only() -> Result<()> {
    let request = request()?;
    let session = BootstrapSession::new(
        Some(ServedSource {
            source: ComponentId::try_new(SOURCE_ID)?,
            stream: StreamId::try_new("seed/out")?,
        }),
        None,
    );
    let provider = PostgresSnapshotFactory.create(&request, &session, None)?;
    assert_eq!(provider.completion(), BootstrapCompletionKind::Quiescent);
    provider.validate_subscriber_scope("instance", "graph", &request.id)?;
    assert!(provider.recovery_reader().is_none());
    assert!(provider
        .validate_subscriber_scope("other", "graph", &request.id)
        .is_err());
    assert!(
        PostgresSnapshotFactory
            .create(&request, &BootstrapSession::default(), None)
            .is_err(),
        "the served source comes from the graph relation"
    );
    let mut retired = request.configuration.clone();
    retired["source"] = serde_json::json!(SOURCE_ID);
    assert!(PostgresSnapshotFactory.describe(&retired).is_err());
    Ok(())
}

/// The snapshot connects with `sslMode` `require` to a remote host
/// unless another mode is written, and with `prefer` to a loopback one.
#[test]
fn an_unwritten_ssl_mode_requires_tls_unless_the_host_is_loopback() -> Result<()> {
    use drasi_postgres_common::config::TlsMode;
    for (host, written, effective) in [
        ("db.example", None, TlsMode::Require),
        ("localhost", None, TlsMode::Prefer),
        ("127.0.0.1", None, TlsMode::Prefer),
        ("db.example", Some("disable"), TlsMode::Disable),
        ("localhost", Some("require"), TlsMode::Require),
    ] {
        let mut value = serde_json::json!({"host": host, "database": "db", "user": "reader", "tables": ["items"]});
        if let Some(mode) = written {
            value["sslMode"] = serde_json::json!(mode);
        }
        let config = PostgresBootstrapConfig::from_value(&value)?;
        assert_eq!(config.ssl_mode(), effective, "{host} {written:?}");
        assert_eq!(config.options().ssl_mode, effective, "{host} {written:?}");
    }
    Ok(())
}

#[test]
fn standalone_configuration_is_flat_camel_case_with_published_defaults() -> Result<()> {
    let definition = definition();
    definition.validate()?;
    let schema = definition.published();
    drasi_plugin_sdk::config::ensure_camel_case(&schema)?;
    let minimal = serde_json::json!({"database": "db", "user": "reader", "tables": ["items"]});
    let parsed = serde_json::to_value(PostgresBootstrapConfig::from_value(&minimal)?)?;
    for (name, field) in definition.details().fields {
        if let Some(default) = field.default {
            assert_eq!(parsed.get(&name), Some(&default), "{name}");
        }
    }
    let shared = drasi_plugin_sdk::config::Schema::new(
        drasi_postgres_common::capture::definition::options(),
    )
    .published();
    for name in [
        "host",
        "port",
        "sslMode",
        "tlsCaPem",
        "tlsClientCertificatePem",
        "tlsClientPrivateKeyPem",
        "tableKeys",
        "password",
    ] {
        assert_eq!(
            schema.fields[name].secret, shared.fields[name].secret,
            "{name} is published as the source publishes it"
        );
    }
    for (key, value) in [
        ("settings", serde_json::json!({})),
        ("max_tables", serde_json::json!(4)),
        ("ssl_mode", serde_json::json!("disable")),
        (
            "tableKeys",
            serde_json::json!([{"table": "items", "key_columns": ["id"]}]),
        ),
    ] {
        let mut config = minimal.clone();
        config[key] = value;
        assert!(
            PostgresSnapshotFactory.describe(&config).is_err(),
            "{key} is refused"
        );
    }
    Ok(())
}

#[test]
fn the_table_selection_is_state_and_bounds_are_runtime() {
    use drasi_plugin_sdk::contracts::FingerprintChange::{Runtime, State};
    drasi_plugin_sdk::testing::assert_bootstrap_changes(
        &PostgresSnapshotFactory,
        &serde_json::json!({"database": "db", "user": "reader", "tables": ["items"]}),
        &[
            ("/tables", serde_json::json!(["items", "orders"]), State),
            ("/maxTables", serde_json::json!(5), Runtime),
            ("/ioTimeoutMs", serde_json::json!(5), Runtime),
            ("/maxDurationMs", serde_json::json!(5), Runtime),
        ],
    );
}

#[test]
fn describe_names_the_refused_setting() -> Result<()> {
    let base = serde_json::json!({"database": "db", "user": "reader", "tables": ["items"]});
    for (key, value, field) in [
        ("tables", serde_json::json!([]), "tables"),
        (
            "tables",
            serde_json::json!(["items", "public.items"]),
            "tables[1]",
        ),
        (
            "tableKeys",
            serde_json::json!([{"table": "orders", "keyColumns": ["id"]}]),
            "tableKeys[0].table",
        ),
        (
            "maxProtocolBytes",
            serde_json::json!(63),
            "maxProtocolBytes",
        ),
        ("user", serde_json::json!(""), "user"),
    ] {
        let mut configuration = base.clone();
        configuration[key] = value;
        let error = PostgresSnapshotFactory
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
