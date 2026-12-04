// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use shared_tests::databases::{DatabaseContainer, MYSQL_PASSWORD};

/// [`config`] for a [`shared_tests::databases::mysql`] container: its port and
/// the fixture's `root` password.
pub(super) fn container_config(database: &DatabaseContainer, output: MySqlOutput) -> MySqlConfig {
    let mut config = config(database.port(), output);
    config.connection.password = MYSQL_PASSWORD.into();
    config
}

pub(super) fn config(port: u16, output: MySqlOutput) -> MySqlConfig {
    MySqlConfig {
        connection: MySqlConnectionConfig {
            host: "127.0.0.1".into(),
            port,
            database: "test".into(),
            user: "root".into(),
            password: "root".into(),
            ssl_mode: TlsMode::Disable,
            tls_verify: ServerVerification::Full,
            tls_ca_pem: None,
            tls_client_cert_pem: None,
            tls_client_key_pem: None,
            server_id: NonZeroU32::new(874).unwrap(),
            heartbeat_interval_ms: NonZeroU64::new(100).unwrap(),
        },
        tables: vec!["items".into()],
        table_keys: Vec::new(),
        start: MySqlStartPosition::End,
        output,
        replay: None,
        transactions: SourceTransactionLimits {
            max_changes: NonZeroUsize::new(20).unwrap(),
            max_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
            max_duration_ms: NonZeroU64::new(5000).unwrap(),
        },
        max_protocol_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
        io_timeout_ms: NonZeroU64::new(5000).unwrap(),
        reconnect_budget_ms: 0,
    }
}

#[test]
fn gtids_and_manual_keys_are_validated_without_changing_existing_configuration_shape() {
    let mut value = config(3306, MySqlOutput::Changes);
    assert!(serde_json::to_value(&value)
        .unwrap()
        .get("table_keys")
        .is_none());
    value.tables.clear();
    value.table_keys.push(crate::TableKey {
        table: "later".into(),
        key_columns: vec!["tenant".into(), "key".into()],
    });
    assert!(value.validate().is_ok());
    value.tables = vec!["items".into()];
    assert!(value.validate().is_err());
    value.table_keys[0].table = "items".into();
    assert!(value.validate().is_ok());
    value.table_keys[0].key_columns.push("key".into());
    assert!(value.validate().is_err());
    assert!(parse_gtid_set("24bc7850-2c16-11e6-a073-0242ac110002:1-9:12").is_ok());
    for set in [
        "",
        ",",
        "not-a-uuid:1",
        "24bc7850-2c16-11e6-a073-0242ac110002:bad",
    ] {
        assert!(parse_gtid_set(set).is_err(), "{set}");
    }
    assert!(parse_gtid_set(&"x".repeat(60 * 1024 + 1)).is_err());
}

#[test]
fn transaction_binding_hashes_only_the_bound_key_facts_stably() -> Result<()> {
    use sha2::{Digest, Sha256};
    let mut value = config(3306, MySqlOutput::Transactions);
    value.start = MySqlStartPosition::Position {
        file: "mysql-bin.000001".into(),
        position: 4,
    };
    let tables = catalog::Tables::from([(
        "items".into(),
        vec![catalog::Column {
            name: "id".into(),
            sql_type: "int".into(),
            key: true,
            nullable: false,
            charset: None,
            collation: None,
        }],
    )]);
    let source = drasi_contracts::ComponentId::try_new("8c950040-bfe1-5104-b7f0-744bb1e73e84")?;
    let stream = drasi_contracts::StreamId::try_new("changes")?;
    // Binding format v2: only the selected table set, key columns and their
    // types are bound, so non-key column changes keep committed cursors.
    let original = br#"["mysql-replication-v2","server","test",{"items":[["id","int"]]},"8c950040-bfe1-5104-b7f0-744bb1e73e84","changes",{"mode":"position","file":"mysql-bin.000001","position":4},null]"#;
    let expected: [u8; 32] = Sha256::digest(original).into();
    assert_eq!(
        source::source_binding(&value, "server", &tables, &source, &stream, None)?,
        expected
    );
    let mut widened = tables.clone();
    widened.get_mut("items").unwrap().push(catalog::Column {
        name: "note".into(),
        sql_type: "text".into(),
        key: false,
        nullable: true,
        charset: Some("utf8mb4".into()),
        collation: Some(255),
    });
    assert_eq!(
        source::source_binding(&value, "server", &widened, &source, &stream, None)?,
        expected,
        "a non-key column change keeps the binding"
    );
    let mut retyped = tables.clone();
    retyped.get_mut("items").unwrap()[0].sql_type = "bigint".into();
    assert_ne!(
        source::source_binding(&value, "server", &retyped, &source, &stream, None)?,
        expected,
        "a key type change alters the binding"
    );
    value.table_keys.push(crate::TableKey {
        table: "items".into(),
        key_columns: vec!["id".into(), "note".into()],
    });
    assert_ne!(
        source::source_binding(&value, "server", &widened, &source, &stream, None)?,
        expected,
        "different key columns alter the binding"
    );
    Ok(())
}

#[test]
fn paired_snapshots_connect_with_the_sources_activation_credentials() {
    let base = config(3306, MySqlOutput::Changes);
    let activation: ActivationCredentials = Default::default();
    assert_eq!(
        with_activation(&base, Some(&activation)).connection.user,
        base.connection.user,
        "before activation the configured login is used"
    );
    *activation.write().expect("activation") = Some(("granted".into(), "secret".into()));
    let active = with_activation(&base, Some(&activation));
    assert_eq!(active.connection.user, "granted");
    assert_eq!(active.connection.password.expose(), "secret");
}

/// Each progress binding declares exactly the durability its replay needs:
/// a whole-transaction source requires durable progress (so binding it to
/// volatile progress is refused before anything starts), and a source
/// without replay keeps no progress or dependency.
#[test]
fn descriptions_declare_the_progress_durability_each_binding_requires() -> Result<()> {
    use drasi_contracts::{
        check_dependency, DurabilityRequirement, OutputDescription, PortId, ProgressPersistence,
        ResourceCapabilities,
    };
    let id = drasi_contracts::ComponentId::try_new("8c950040-bfe1-5104-b7f0-744bb1e73e84")?;
    let descriptor = MySqlBinlogCapture::describe(id, MySqlOutput::Transactions)?;
    let out = PortId::try_new("out")?;
    for (progress, persistence, dependency) in [
        (MySqlProgress::None, ProgressPersistence::Volatile, None),
        (
            MySqlProgress::Single,
            ProgressPersistence::Durable,
            Some(("source_progress", DurabilityRequirement::Durable)),
        ),
    ] {
        let declared = description(progress, &descriptor);
        assert_eq!(declared.component.progress, persistence, "{progress:?}");
        // Outputs carry source replay progress, not a producer identity.
        assert_eq!(declared.output(&out), OutputDescription::UNTRACKED);
        declared
            .validate(&descriptor)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        match dependency {
            None => assert!(declared.dependencies.is_empty(), "{progress:?}"),
            Some((name, durability)) => {
                assert_eq!(declared.dependencies.len(), 1, "{progress:?}");
                assert_eq!(declared.dependencies[name].durability, durability);
                assert!(check_dependency(&declared, name, ResourceCapabilities::DURABLE).is_ok());
                assert_eq!(
                    check_dependency(&declared, name, ResourceCapabilities::VOLATILE).is_ok(),
                    durability == DurabilityRequirement::Any,
                    "{progress:?} against volatile progress"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn checkpoint_position_bounds_are_enforced_before_decoding() -> Result<()> {
    use bytes::Bytes;
    use drasi_contracts::{SourceProgressKey, SourceProgressSnapshot, MAX_SOURCE_POSITION_BYTES};
    use drasi_core_types::interface::SourceCheckpoint;
    let source = drasi_contracts::ComponentId::try_new("f30c4348-e05b-5450-987e-f320584b70e3")?;
    let position = binlog::Position {
        version: 1,
        binding: [7; 32],
        file: "mysql-bin.000001".into(),
        start: 4,
        end: 100,
        digest: [1; 32],
    };
    let key = SourceProgressKey::Source(source.clone());
    let mut bytes = serde_json::to_vec(&position)?;
    bytes.resize(MAX_SOURCE_POSITION_BYTES, b' ');
    let mut snapshot = SourceProgressSnapshot {
        checkpoints: [(
            key.clone(),
            SourceCheckpoint::new(position.sequence()?, Some(Bytes::from(bytes.clone()))),
        )]
        .into(),
        ..Default::default()
    };
    assert_eq!(
        source::checkpoint(&snapshot, &source, [7; 32])?,
        Some(position)
    );
    bytes.push(b' ');
    snapshot
        .checkpoints
        .get_mut(&key)
        .context("checkpoint")?
        .source_position = Some(Bytes::from(bytes));
    assert!(source::checkpoint(&snapshot, &source, [7; 32])
        .expect_err("over bound")
        .to_string()
        .contains("position limit"));
    Ok(())
}

#[test]
fn snapshot_scopes_hash_table_keys_in_their_v1_encoding() {
    // The shared TableKey serializes `keyColumns`; persisted handovers bind
    // the earlier `key_columns` bytes.
    let keys = [crate::TableKey {
        table: "items".into(),
        key_columns: vec!["id".into()],
    }];
    assert_eq!(
        super::snapshot::hashed_table_keys(&keys).unwrap(),
        br#"[{"table":"items","key_columns":["id"]}]"#
    );
}
