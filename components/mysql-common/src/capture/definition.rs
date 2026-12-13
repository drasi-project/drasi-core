// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published options of [`MySqlSourceSettings`]: one description,
//! default and bound per flat setting, shared by the source factories
//! and the bootstrap providers so their schemas cannot drift.

use super::settings::*;
use drasi_network_common::client_tls::{ClientTls, ServerVerification, TlsMode};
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

/// Every [`MySqlSourceSettings`] option, used by the source factories and
/// the bootstrap providers.
pub fn options() -> Vec<Field> {
    vec![
        string("host", false, "MySQL host name or address.").default("localhost"),
        Field::new("port", ValueType::Integer, false, "MySQL port.")
            .default(DEFAULT_PORT)
            .minimum(1)
            .maximum(65_535),
        string("database", true, "Database (schema) to capture. Any MySQL identifier."),
        string("user", true, "Login user. It needs REPLICATION SLAVE, REPLICATION CLIENT and SELECT on the captured tables (see CONFIGURATION.md)."),
        string("password", false, "Login password. A secret reference; omit when the host supplies activation credentials.").secret(),
        TlsMode::option("tlsVerify weakens the check explicitly."),
        ServerVerification::option(),
        Field::new("serverId", ValueType::Integer, false, "Replica server ID used for the binlog dump. Must be unique among the server's replicas.")
            .minimum(1)
            .maximum(u64::from(u32::MAX))
            .default_description("derived from the component ID"),
        integer("heartbeatIntervalMs", "Heartbeat period requested from the server. No event or heartbeat for three periods (at least ioTimeoutMs) is a dead connection.", DEFAULT_HEARTBEAT_INTERVAL_MS, 1),
        Field::new("tables", ValueType::Array, false, "Tables to capture. Empty captures every supported base table and skips (with a warning) tables it cannot capture.")
            .default(json!([])),
        Field::new("tableKeys", ValueType::Array, false, "Explicit keys, as {\"table\": \"name\", \"keyColumns\": [..]}, for tables without a usable primary key. Positional factories use @N column offsets.")
            .default(json!([])),
        string("startFrom", false, "Where streaming starts before the first checkpoint: end, beginning, gtid (startGtidSet), position (startBinlogFile and startBinlogPosition) or snapshot (a coordinated bootstrap).")
            .default("end")
            .allowed([json!("end"), json!("beginning"), json!("gtid"), json!("position"), json!("snapshot")]),
        string("startGtidSet", false, "GTID set for startFrom gtid."),
        string("startBinlogFile", false, "Binary log file for startFrom position."),
        Field::new("startBinlogPosition", ValueType::Integer, false, "Offset in startBinlogFile for startFrom position (at least 4).")
            .minimum(4)
            .maximum(u64::from(u32::MAX)),
        integer("snapshotLockTimeoutMs", "Longest wait for FLUSH TABLES WITH READ LOCK while a coordinated snapshot establishes its view.", DEFAULT_SNAPSHOT_LOCK_TIMEOUT_MS, 1),
        integer("maxTransactionChanges", "Largest number of changes in one source transaction.", DEFAULT_MAX_TRANSACTION_CHANGES as u64, 1),
        integer("maxTransactionBytes", "Largest encoded size of one source transaction, in bytes.", DEFAULT_MAX_TRANSACTION_BYTES as u64, 1),
        integer("maxTransactionDurationMs", "Deadline for assembling and publishing one source transaction.", DEFAULT_MAX_TRANSACTION_DURATION_MS, 1),
        integer("maxProtocolBytes", "Largest MySQL packet, binlog event or catalog result accepted, in bytes. Also bounds the pause buffer.", DEFAULT_MAX_PROTOCOL_BYTES as u64, 256),
        integer("ioTimeoutMs", "Deadline for connection setup (connect, TLS, authentication and replication registration) and for every read: each catalog query and each packet exchange.", DEFAULT_IO_TIMEOUT_MS, 1),
        Field::new("reconnectBudgetMs", ValueType::Integer, false, "Total time to keep reconnecting, with jittered exponential backoff, after a transport failure. 0 disables reconnection.")
            .default(DEFAULT_RECONNECT_BUDGET_MS)
            .minimum(0)
            .maximum(MAX_RECONNECT_BUDGET_MS),
    ]
    .into_iter()
    .chain(ClientTls::fields(
        "The default roots are the system roots. Server verification follows tlsVerify; a \
         client certificate requires an sslMode other than disable.",
        true,
    ))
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
