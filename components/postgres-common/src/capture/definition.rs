// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published options of [`PostgresTransactionConfig`]: one description,
//! default and bound per flat setting, shared by the source factories
//! and the standalone snapshot so their schemas cannot drift.

use super::settings::*;
use drasi_network_common::client_tls::ClientTls;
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

// Change classes, as a source's update plan classifies them: what its
// committed cursor and slot are bound to (the database, publication, table
// selection and keys, slot ownership and name, and `startLsn`, which a cursor
// may already have passed) is `state` (unmarked); connection, credentials,
// TLS, timing and protocol limits are bound when replication opens
// (`runtime`); `reconnectBudgetMs` is read only when a connection fails
// (`live`).
//
// The transaction limits may only grow for a source that retains a
// transaction, which no fingerprint can express: they are `runtime`, so
// raising one (the remedy for a commit that exceeds it) keeps the cursor; a
// smaller limit fails such a commit again until it is raised.
const RUNTIME: ChangeClass = ChangeClass::Runtime;

/// The connection options: host, port, database, login and `sslMode`.
fn connection_options() -> [Field; 6] {
    [
        string("host", false, "PostgreSQL host name or address.").default("localhost").change(RUNTIME),
        Field::new("port", ValueType::Integer, false, "PostgreSQL port.")
            .default(DEFAULT_PORT)
            .minimum(1)
            .maximum(65_535)
            .change(RUNTIME),
        string("database", true, "Database to replicate. Must match the server's reported database name."),
        string("user", true, "Login role. It needs the REPLICATION attribute and SELECT on the published tables; managed slots also need permission to create and drop slots.").change(RUNTIME),
        string("password", false, "Login password. A secret reference; omit when the host supplies activation credentials.").secret().change(RUNTIME),
        crate::config::TlsMode::option("").change(RUNTIME),
    ]
}

fn table_keys() -> Field {
    Field::new("tableKeys", ValueType::Array, false, "Explicit keys, as {\"table\": \"schema.table\", \"keyColumns\": [..]}, for tables without a usable primary key. The replica identity must carry the key columns.")
        .default(json!([]))
}

fn max_protocol_bytes() -> Field {
    integer(
        "maxProtocolBytes",
        "Largest PostgreSQL protocol message or catalog result accepted, in bytes.",
        DEFAULT_MAX_PROTOCOL_BYTES as u64,
        64,
    )
    .change(RUNTIME)
}

/// Every [`PostgresTransactionConfig`] option, with its change class.
pub fn options() -> Vec<Field> {
    let [host, port, database, user, password, ssl_mode] = connection_options();
    vec![
        host,
        port,
        database,
        user,
        password,
        ssl_mode,
        string("publication", true, "Publication to stream. It must publish insert, update and delete, and must not publish truncate; a TRUNCATE of a selected table published later fails the source."),
        Field::new("tables", ValueType::Array, false, "Tables to emit as schema.table (public may be omitted). Empty emits every publication table; a table added to the publication later then stops the source with a schema-change error.")
            .default(json!([])),
        table_keys(),
        string("slotOwnership", false, "managed: the source creates its replication slot on first start and drops it on erasing removal; the name is derived from the graph and source identifiers. external: an operator owns slotName and the source never creates or drops it.")
            .default("managed")
            .allowed([json!("managed"), json!("external")]),
        string("slotName", false, "The operator-owned slot for external ownership: 1 to 63 lowercase letters, digits or underscores. Rejected for managed ownership."),
        string("startLsn", false, "Initial cursor (for example 0/16B3748) used before the first checkpoint. When absent, streaming starts at the slot's confirmed position. Not allowed with coordinatedSnapshot."),
        integer("maxTransactionChanges", "Largest number of changes in one whole transaction: a larger commit fails without publishing anything of it, the slot keeps its WAL, and it replays whole after the limit is raised. Row outputs buffer up to this many changes and stream larger commits instead.", DEFAULT_MAX_TRANSACTION_CHANGES as u64, 1).change(RUNTIME),
        integer("maxTransactionBytes", "Largest encoded size of one whole transaction, in bytes, with the same behaviour as maxTransactionChanges (row outputs stream larger commits).", DEFAULT_MAX_TRANSACTION_BYTES as u64, 1).change(RUNTIME),
        integer("maxTransactionDurationMs", "Deadline for assembling and publishing one whole transaction (row outputs: for buffering one).", DEFAULT_MAX_TRANSACTION_DURATION_MS, 1).change(RUNTIME),
        max_protocol_bytes(),
        integer("ioTimeoutMs", "Deadline for connection setup (connect, TLS, authentication, slot and catalog checks) and for every read: each catalog query, each server message once it starts arriving, and each feedback write. Also bounds each start, with the host's start deadline.", DEFAULT_IO_TIMEOUT_MS, 1).change(RUNTIME),
        integer("feedbackIntervalMs", "Interval between standby status messages. Keep it below the server's wal_sender_timeout (60 s by default); paused sources rely on it to stay connected.", DEFAULT_FEEDBACK_INTERVAL_MS, 1).change(RUNTIME),
        Field::new("reconnectBudgetMs", ValueType::Integer, false, "Total time to keep reconnecting, with jittered exponential backoff, after a transport failure. 0 disables reconnection.")
            .default(DEFAULT_RECONNECT_BUDGET_MS)
            .minimum(0)
            .maximum(MAX_RECONNECT_BUDGET_MS)
            .change(ChangeClass::Live),
        Field::new("stoppedHistoryLimitBytes", ValueType::Integer, false, "While every subscriber is stopped, the WAL the slot keeps behind the server's WAL end, in bytes. Beyond it the source releases the oldest WAL, and a subscriber that returns behind the release takes a new snapshot (AutoReset) or fails (Strict). While any subscriber runs, its position bounds the slot instead.")
            .default(DEFAULT_STOPPED_HISTORY_LIMIT_BYTES)
            .minimum(0)
            .change(RUNTIME),
    ]
    .into_iter()
    .chain(tls_options())
    .collect()
}

/// The options a standalone snapshot takes from the source, each as the
/// source publishes it: the connection options, the TLS options, `tableKeys`
/// and `maxProtocolBytes`.
pub fn snapshot_options() -> Vec<Field> {
    connection_options()
        .into_iter()
        .chain([table_keys(), max_protocol_bytes()])
        .chain(tls_options())
        .collect()
}

/// The client TLS options ([`ClientTls`]), bound when a connection opens
/// (`runtime`).
pub fn tls_options() -> Vec<Field> {
    ClientTls::fields(
        "The default roots are the system roots. A client certificate requires an sslMode \
         other than disable.",
        true,
    )
    .into_iter()
    .map(|field| field.change(RUNTIME))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::config::Schema;

    #[test]
    fn options_describe_exactly_the_settings_and_their_defaults() {
        let definition = Schema::new(options());
        let minimal = json!({"database": "app", "user": "u", "publication": "p"});
        let parsed: PostgresTransactionConfig = serde_json::from_value(minimal.clone()).unwrap();
        let exposed = serde_json::to_value(&parsed).unwrap();
        let schema = definition.published();
        for name in exposed.as_object().unwrap().keys() {
            assert!(schema.fields.contains_key(name), "{name} is published");
        }
        for (name, field) in definition.details().fields {
            if let Some(default) = field.default {
                // An empty list is omitted from the serialized settings.
                let empty = json!([]);
                let value = exposed.get(&name).unwrap_or(&empty);
                assert_eq!(value, &default, "{name}");
            }
        }
    }
}
