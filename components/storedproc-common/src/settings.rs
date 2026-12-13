// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration rules shared by the stored-procedure reactions, so the same
//! setting means the same thing in each.
//!
//! | Setting | Meaning |
//! |---|---|
//! | `host`, `port`, `database`, `progressTable` | The destination cursor's identity: a change is unsupported in place (remove the reaction with Erase and add a new one). |
//! | `progressTable` | `table` or `schema.table` ([`crate::ProgressTable`]); the dead-letter table is `<table>_dead_letter` beside it. |
//! | `maxStreams` | Cursor rows this reaction may own, 1..=1,000,000 (default 4096). |
//! | `onPermanentFailure` | `stall` (default) or `skip`: a skipped operation is recorded in the dead-letter table atomically with the cursor advance. A change is a Replace. |
//! | `commandTimeoutMs` | Bound on each statement of an operation. |
//! | `connectTimeoutMs` | Bound on one connection attempt. |
//! | `shutdownTimeoutMs` | Bound on closing or retiring the session at Stop and Dispose when the host gives no deadline. |
//!
//! There is no in-reaction retry budget: the graph retries transient failures.
//!
//! Each setting's change class (`x-drasi-change`, [`marked`]) follows how a
//! reaction applies it: `state` for the cursor's identity and
//! `deliveryGuarantee` (cursor rows of one guarantee never match items of
//! the other), `runtime` for the login, transport and `onPermanentFailure`,
//! and `live` for what the running reaction reads per operation or connect
//! (routes, templates, `maxStreams`, timeouts). The output aliases are
//! derived from the graph and take no class.

use crate::cursor::{DEFAULT_MAX_STREAMS, MAX_STREAMS_LIMIT};
use anyhow::Result;
use drasi_plugin_sdk::contracts::ChangeClass;
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
use serde_json::json;
use std::time::Duration;

/// The default bound on closing or retiring the session.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 10_000;
/// The default bound on one statement.
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 30_000;
/// The default bound on one connection attempt.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
/// Upper bound on every configured duration.
pub const MAX_DURATION_MS: u64 = 3_600_000;

pub fn default_max_streams() -> u32 {
    DEFAULT_MAX_STREAMS
}
pub fn default_shutdown_timeout_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}
pub fn default_command_timeout_ms() -> u64 {
    DEFAULT_COMMAND_TIMEOUT_MS
}
pub fn default_connect_timeout_ms() -> u64 {
    DEFAULT_CONNECT_TIMEOUT_MS
}

/// Checks `maxStreams`.
pub fn validate_max_streams(max_streams: u32) -> Result<()> {
    drasi_contracts::ConfigurationRefusal::ensure(
        (1..=MAX_STREAMS_LIMIT).contains(&max_streams),
        "maxStreams",
        format!("maxStreams must be in 1..={MAX_STREAMS_LIMIT}"),
    )?;
    Ok(())
}

/// Checks a millisecond duration setting.
pub fn validate_duration(name: &str, value: u64) -> Result<Duration> {
    drasi_contracts::ConfigurationRefusal::ensure(
        (1..=MAX_DURATION_MS).contains(&value),
        name,
        format!("{name} must be in 1..={MAX_DURATION_MS}"),
    )?;
    Ok(Duration::from_millis(value))
}

/// The `allowRemotePlaintext` description shared by the reactions.
pub const ALLOW_REMOTE_PLAINTEXT: &str = "Permit sslMode disable for a host that is not \
    localhost or a loopback address. Data and authentication then travel unencrypted.";

/// Why the reactions refuse `sslMode: prefer`, which the sources accept.
pub const PREFER_REFUSED: &str = "sslMode prefer is refused by the stored-procedure reactions: it \
    would silently send data unencrypted to a server that does not offer TLS; use sslMode \
    require, or disable (with allowRemotePlaintext for a non-loopback host)";

/// The change class of a setting every stored-procedure reaction has, as
/// [`crate::reaction::plan`] applies its update; `None` for a backend's own
/// setting.
pub fn shared_change(field: &str) -> Option<ChangeClass> {
    use ChangeClass::*;
    Some(match field {
        "host" | "port" | "database" | "progressTable" | "deliveryGuarantee" => State,
        "user"
        | "password"
        | "sslMode"
        | "allowRemotePlaintext"
        | "tlsCaPem"
        | "tlsClientCertificatePem"
        | "tlsClientPrivateKeyPem"
        | "onPermanentFailure" => Runtime,
        "routes" | "defaultTemplate" | "maxStreams" | "commandTimeoutMs" | "connectTimeoutMs"
        | "shutdownTimeoutMs" => Live,
        _ => return None,
    })
}

/// The schema of `fields`, each marked with its change class: the backend's
/// `own` class, else the shared one ([`shared_change`]). A field neither
/// classifies stays unmarked, which counts as `state`.
pub fn marked(
    fields: impl IntoIterator<Item = Field>,
    own: impl Fn(&str) -> Option<ChangeClass>,
) -> Schema {
    Schema::new(fields.into_iter().map(|field| {
        match own(field.name()).or_else(|| shared_change(field.name())) {
            Some(class) => field.change(class),
            None => field,
        }
    }))
}

/// The published `sslMode` option of the reactions: `require` (the default) or
/// `disable`, the values of the shared `TlsMode` (`drasi-network-common`)
/// without `prefer` ([`PREFER_REFUSED`]).
pub fn ssl_mode_option() -> Field {
    Field::new(
        "sslMode",
        ValueType::String,
        false,
        "require: verified TLS (trusted chain and matching host name, verify-full). disable: \
         plaintext, refused for a non-loopback host unless allowRemotePlaintext is true. prefer \
         is refused: a reaction would silently send data unencrypted to a server that does not \
         offer TLS.",
    )
    .default("require")
    .allowed([json!("require"), json!("disable")])
}

/// Secure by default: plaintext (`requires_tls` is false) only to this
/// machine unless explicitly allowed.
pub fn validate_transport(
    requires_tls: bool,
    allow_remote_plaintext: bool,
    host: &str,
) -> Result<()> {
    drasi_contracts::ConfigurationRefusal::ensure(
        requires_tls
            || allow_remote_plaintext
            || drasi_network_common::config::is_loopback_host(host),
        "sslMode",
        format!(
            "sslMode disable sends credentials and data unencrypted to the non-loopback host \
         '{host}'; use sslMode require or set allowRemotePlaintext"
        ),
    )?;
    Ok(())
}

/// The unsupported-update reason for a changed cursor-identity field.
pub fn cursor_identity_changed(field: &str) -> String {
    format!(
        "{field} identifies where the destination cursor lives; changing it would move every \
         stream's cursor and lose its completed prefix (refused or repeated operations). Remove \
         the reaction with Erase and add a new one instead"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_is_refused_for_remote_hosts_unless_allowed() {
        for host in ["localhost", "127.0.0.1", "::1", "[::1]"] {
            validate_transport(false, false, host).unwrap();
        }
        assert!(validate_transport(false, false, "db.example").is_err());
        validate_transport(false, true, "db.example").unwrap();
        validate_transport(true, false, "db.example").unwrap();
    }
}
