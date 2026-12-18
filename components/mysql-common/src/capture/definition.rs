// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published options of [`MySqlSourceSettings`]: one description,
//! default, bound and change class per flat setting, shared by the source
//! factories and the standalone snapshot so their schemas cannot drift.

use super::settings::*;
use drasi_network_common::client_tls::{ClientTls, ServerVerification, TlsMode};
use drasi_plugin_sdk::contracts::ChangeClass;
use drasi_plugin_sdk::{config::Field, config::ValueType};
use serde_json::json;

fn string(name: &str, required: bool, description: &str) -> Field {
    Field::new(name, ValueType::String, required, description)
}

fn integer(name: &str, description: &str, default: u64, minimum: i64) -> Field {
    Field::new(name, ValueType::Integer, false, description)
        .default(default)
        .minimum(minimum)
}

// Change classes, as a tracked source's update plan classifies them: what
// its committed cursor and emitted element identities are bound to (the
// database, table selection and keys, and the start fields, which a cursor
// may already have passed) is `state` (unmarked); connection, credentials,
// TLS, `serverId`, timing and protocol limits are bound when replication
// opens (`runtime`); `reconnectBudgetMs` is read only when a connection
// fails (`live`). A factory without a cursor marks the start fields
// `runtime` ([`START_FIELDS`]).
//
// The transaction limits may only grow for a source that retains a
// transaction, which no fingerprint can express: they are `runtime`, so
// raising one keeps the cursor; a smaller limit fails such a transaction
// again until it is raised.
const RUNTIME: ChangeClass = ChangeClass::Runtime;

/// The options that choose where streaming starts before the first
/// checkpoint.
pub const START_FIELDS: [&str; 4] = [
    "startFrom",
    "startGtidSet",
    "startBinlogFile",
    "startBinlogPosition",
];

/// The connection options: host, port, database, login, `sslMode` and
/// `tlsVerify`.
fn connection_options() -> [Field; 7] {
    [
        string("host", false, "MySQL host name or address.").default("localhost").change(RUNTIME),
        Field::new("port", ValueType::Integer, false, "MySQL port.")
            .default(DEFAULT_PORT)
            .minimum(1)
            .maximum(65_535)
            .change(RUNTIME),
        string("database", true, "Database (schema) to capture. Any MySQL identifier."),
        string("user", true, "Login user. It needs REPLICATION SLAVE, REPLICATION CLIENT and SELECT on the captured tables (see CONFIGURATION.md).").change(RUNTIME),
        string("password", false, "Login password. A secret reference; omit when the host supplies activation credentials.").secret().change(RUNTIME),
        TlsMode::option("tlsVerify weakens the check explicitly."),
        ServerVerification::option(),
    ]
}

/// The table selection and keys.
fn table_options() -> [Field; 2] {
    [
        Field::new("tables", ValueType::Array, false, "Tables to capture. Empty captures every supported base table and skips (with a warning) tables it cannot capture.")
            .default(json!([])),
        Field::new("tableKeys", ValueType::Array, false, "Explicit keys, as {\"table\": \"name\", \"keyColumns\": [..]}, for tables without a usable primary key. Positional factories use @N column offsets.")
            .default(json!([])),
    ]
}

/// The protocol limits: `maxProtocolBytes` and `ioTimeoutMs`.
fn protocol_options() -> [Field; 2] {
    [
        integer("maxProtocolBytes", "Largest MySQL packet, binlog event or catalog result accepted, in bytes. Also bounds the pause buffer.", DEFAULT_MAX_PROTOCOL_BYTES as u64, 256).change(RUNTIME),
        integer("ioTimeoutMs", "Deadline for connection setup (connect, TLS, authentication and replication registration) and for every read: each catalog query and each packet exchange.", DEFAULT_IO_TIMEOUT_MS, 1).change(RUNTIME),
    ]
}

/// The client TLS options ([`ClientTls`]).
fn tls_options() -> Vec<Field> {
    ClientTls::fields(
        "The default roots are the system roots. Server verification follows tlsVerify; a \
         client certificate requires an sslMode other than disable.",
        true,
    )
}

/// Every [`MySqlSourceSettings`] option, with its change class, used by the
/// source factories: the [`snapshot_options`] and the replication options.
pub fn options() -> Vec<Field> {
    let mut options = snapshot_options();
    options.extend([
        Field::new("serverId", ValueType::Integer, false, "Replica server ID used for the binlog dump. Must be unique among the server's replicas.")
            .minimum(1)
            .maximum(u64::from(u32::MAX))
            .default_description("derived from the component ID")
            .change(RUNTIME),
        integer("heartbeatIntervalMs", "Heartbeat period requested from the server. No event or heartbeat for three periods (at least ioTimeoutMs) is a dead connection.", DEFAULT_HEARTBEAT_INTERVAL_MS, 1).change(RUNTIME),
        string("startFrom", false, "Where streaming starts before the first checkpoint: end, beginning, gtid (startGtidSet), position (startBinlogFile and startBinlogPosition) or snapshot (a coordinated bootstrap).")
            .default("end")
            .allowed([json!("end"), json!("beginning"), json!("gtid"), json!("position"), json!("snapshot")]),
        string("startGtidSet", false, "GTID set for startFrom gtid."),
        string("startBinlogFile", false, "Binary log file for startFrom position."),
        Field::new("startBinlogPosition", ValueType::Integer, false, "Offset in startBinlogFile for startFrom position (at least 4).")
            .minimum(4)
            .maximum(u64::from(u32::MAX)),
        integer("snapshotLockTimeoutMs", "Longest wait for FLUSH TABLES WITH READ LOCK while a coordinated snapshot establishes its view.", DEFAULT_SNAPSHOT_LOCK_TIMEOUT_MS, 1).change(RUNTIME),
        integer("maxTransactionChanges", "Largest number of changes in one source transaction.", DEFAULT_MAX_TRANSACTION_CHANGES as u64, 1).change(RUNTIME),
        integer("maxTransactionBytes", "Largest encoded size of one source transaction, in bytes.", DEFAULT_MAX_TRANSACTION_BYTES as u64, 1).change(RUNTIME),
        integer("maxTransactionDurationMs", "Deadline for assembling and publishing one source transaction.", DEFAULT_MAX_TRANSACTION_DURATION_MS, 1).change(RUNTIME),
        Field::new("reconnectBudgetMs", ValueType::Integer, false, "Total time to keep reconnecting, with jittered exponential backoff, after a transport failure. 0 disables reconnection.")
            .default(DEFAULT_RECONNECT_BUDGET_MS)
            .minimum(0)
            .maximum(MAX_RECONNECT_BUDGET_MS)
            .change(ChangeClass::Live),
    ]);
    options
}

/// The options a standalone snapshot takes from the source, each as the
/// source publishes it: the connection and TLS options, `tables`,
/// `tableKeys` and the protocol limits. A snapshot neither replicates nor
/// starts anywhere, so the replication, start, transaction and reconnect
/// options are the source's alone.
pub fn snapshot_options() -> Vec<Field> {
    connection_options()
        .into_iter()
        .chain(table_options())
        .chain(protocol_options())
        .chain(tls_options())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::MySqlSourceSettings;
    use drasi_plugin_sdk::config::Schema;

    #[test]
    fn options_describe_exactly_the_settings_and_their_defaults() {
        let mut settings = MySqlSourceSettings::new("h", 3306, "app", "u");
        settings.ssl_mode = Some(TlsMode::Require);
        settings.tls_ca_pem = Some("x".into());
        settings.tls_client_certificate_pem = Some("x".into());
        settings.tls_client_private_key_pem = Some("x".into());
        settings.server_id = std::num::NonZeroU32::new(1);
        settings.start_gtid_set = Some("x".into());
        settings.start_binlog_file = Some("x".into());
        settings.start_binlog_position = Some(4);
        let serialized = serde_json::to_value(&settings).unwrap();
        let definition = Schema::new(options());
        assert!(definition
            .published()
            .fields
            .keys()
            .eq(serialized.as_object().unwrap().keys()));
        let defaults =
            serde_json::to_value(MySqlSourceSettings::new("localhost", 3306, "a", "u")).unwrap();
        for (name, field) in definition.details().fields {
            if let (Some(default), Some(actual)) = (field.default, defaults.get(&name)) {
                assert_eq!(actual, &default, "{name}");
            }
        }
    }
}
