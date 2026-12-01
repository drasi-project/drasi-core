// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Published configuration of `drasi.mysql/storedproc`: one flat camelCase
//! object.
//!
//! Every check that does not need the graph's incoming edges lives here.
//! Serialization returns secrets because `configuration()` is the
//! persistence hook; `Debug` never prints them.

use anyhow::{ensure, Context, Result};
use drasi_contracts::{DeliveryGuarantee, OutputAliases, PermanentFailurePolicy, SinkOutputs};
use drasi_mysql_common::storedproc::delivery;
use drasi_network_common::client_tls::ClientTls;
pub use drasi_network_common::client_tls::TlsMode;
use drasi_reaction_common::{OperationType, QueryConfig};
use drasi_storedproc_common::settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, fmt};

/// Default MySQL port.
pub const DEFAULT_PORT: u16 = 3306;
/// Default deadline for one SQL command (each statement of an operation).
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 30_000;
/// Default deadline for one connection attempt (TCP, TLS, authentication).
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = settings::DEFAULT_CONNECT_TIMEOUT_MS;
/// Default bound on Stop and Dispose cleanup when the host sets no deadline.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = settings::DEFAULT_SHUTDOWN_TIMEOUT_MS;
/// Default maximum MySQL protocol packet, which bounds one command.
pub const DEFAULT_MAX_PROTOCOL_BYTES: usize = 8 << 20;
/// Upper bound on `maxProtocolBytes`.
pub const MAX_PROTOCOL_BYTES: usize = 64 << 20;
/// Lower bound on `maxProtocolBytes`.
pub const MIN_PROTOCOL_BYTES: usize = 4096;
/// Upper bound on any configured duration.
pub const MAX_DURATION_MS: u64 = settings::MAX_DURATION_MS;
/// Upper bound on `maxStreams`.
pub const MAX_STREAMS: u32 = drasi_storedproc_common::cursor::MAX_STREAMS_LIMIT;

fn host() -> String {
    "localhost".into()
}
fn port() -> u16 {
    DEFAULT_PORT
}
fn command_timeout() -> u64 {
    DEFAULT_COMMAND_TIMEOUT_MS
}
fn connect_timeout() -> u64 {
    DEFAULT_CONNECT_TIMEOUT_MS
}
fn shutdown_timeout() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}
fn protocol_bytes() -> usize {
    DEFAULT_MAX_PROTOCOL_BYTES
}
fn progress_table() -> String {
    delivery::DEFAULT_PROGRESS_TABLE.into()
}
fn max_streams() -> u32 {
    delivery::DEFAULT_MAX_STREAMS
}

/// Settings of the MySQL stored-procedure sink.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MySqlStoredProcConfig {
    #[serde(default = "host")]
    pub host: String,
    #[serde(default = "port")]
    pub port: u16,
    pub database: String,
    /// Empty when activation credentials supply the account.
    #[serde(default)]
    pub user: String,
    /// Secret. Empty when activation credentials supply the account.
    #[serde(default)]
    pub password: String,
    /// Verified TLS (`require`, the default), opportunistic TLS (`prefer`)
    /// or plaintext (`disable`). `prefer` and `disable` are refused for a
    /// non-loopback host unless `allow_remote_plaintext` is set.
    #[serde(default = "default_ssl_mode")]
    pub ssl_mode: TlsMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_remote_plaintext: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Secret. Private key (PEM) of the client certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<String>,
    /// Optional aliases for the incoming outputs; the graph supplies each
    /// output's producing component, port and stream.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub routes: HashMap<String, QueryConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<QueryConfig>,
    /// Destination cursor table in `database`.
    #[serde(default = "progress_table")]
    pub progress_table: String,
    /// Delivery streams this component may hold in the cursor table.
    #[serde(default = "max_streams")]
    pub max_streams: u32,
    /// `exactlyOnce` (default) accepts only producers with persistent
    /// progress; `atLeastOnce` also accepts in-memory queries.
    #[serde(default)]
    pub delivery_guarantee: DeliveryGuarantee,
    /// `stall` (default) or `skip`: a skipped operation is recorded in the
    /// dead-letter table atomically with the cursor advance.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
    #[serde(default = "command_timeout")]
    pub command_timeout_ms: u64,
    #[serde(default = "connect_timeout")]
    pub connect_timeout_ms: u64,
    #[serde(default = "shutdown_timeout")]
    pub shutdown_timeout_ms: u64,
    #[serde(default = "protocol_bytes")]
    pub max_protocol_bytes: usize,
}

impl fmt::Debug for MySqlStoredProcConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MySqlStoredProcConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("user", &self.user)
            .field("password", &"[REDACTED]")
            .field("ssl_mode", &self.ssl_mode)
            .field("outputs", &self.outputs)
            .field("routes", &self.routes)
            .field("default_template", &self.default_template)
            .field("progress_table", &self.progress_table)
            .field("max_streams", &self.max_streams)
            .field("delivery_guarantee", &self.delivery_guarantee)
            .field("on_permanent_failure", &self.on_permanent_failure)
            .finish_non_exhaustive()
    }
}

/// Template keys accepted inside `routes.<alias>` and `defaultTemplate`.
const OPERATIONS: [&str; 3] = ["added", "updated", "deleted"];

/// `QueryConfig` flattens an extension and so accepts unknown keys; reject
/// misspellings (`adedd`, `templat`) before deserializing.
fn validate_template_shape(value: &Value) -> Result<()> {
    let check = |config: &Value, location: &str| -> Result<()> {
        let object = config
            .as_object()
            .with_context(|| format!("{location} must be an object"))?;
        for (operation, spec) in object {
            ensure!(
                OPERATIONS.contains(&operation.as_str()),
                "{location}: unknown operation '{operation}' (expected added, updated or deleted)"
            );
            let spec = spec
                .as_object()
                .with_context(|| format!("{location}.{operation} must be an object"))?;
            for key in spec.keys() {
                ensure!(
                    key == "template",
                    "{location}.{operation}: unknown field '{key}' (expected template)"
                );
            }
        }
        Ok(())
    };
    if let Some(default) = value.get("defaultTemplate").filter(|v| !v.is_null()) {
        check(default, "defaultTemplate")?;
    }
    if let Some(routes) = value.get("routes") {
        for (alias, config) in routes.as_object().context("routes must be an object")? {
            check(config, &format!("routes.{alias}"))?;
        }
    }
    Ok(())
}

impl MySqlStoredProcConfig {
    /// Deserializes and validates everything that does not depend on the
    /// graph's incoming edges.
    pub fn parse(value: Value) -> Result<Self> {
        Self::parse_with_activation_credentials(value, false)
    }

    /// As [`Self::parse`]; `credentials_bound` permits an empty account
    /// because activation credentials supply it at Start.
    pub fn parse_with_activation_credentials(
        value: Value,
        credentials_bound: bool,
    ) -> Result<Self> {
        validate_template_shape(&value)?;
        let config: Self = serde_json::from_value(value)?;
        config.validate_with_activation_credentials(credentials_bound)?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_with_activation_credentials(false)
    }

    pub fn validate_with_activation_credentials(&self, credentials_bound: bool) -> Result<()> {
        ensure!(!self.host.trim().is_empty(), "host is required");
        ensure!(self.port != 0, "port must be in 1..=65535");
        ensure!(
            drasi_mysql_common::is_valid_identifier(&self.database) && self.database.len() <= 64,
            "database must be a MySQL identifier of letters, digits and underscores (at most 64)"
        );
        ensure!(
            credentials_bound || !self.user.is_empty(),
            "user is required unless activation credentials are bound"
        );
        ensure!(
            [&self.host, &self.database, &self.user, &self.password]
                .iter()
                .all(|value| !value.contains('\0') && value.len() <= 4096),
            "connection settings must not contain NUL and must be at most 4096 bytes"
        );
        ensure!(
            (MIN_PROTOCOL_BYTES..=MAX_PROTOCOL_BYTES).contains(&self.max_protocol_bytes),
            "maxProtocolBytes must be in {MIN_PROTOCOL_BYTES}..={MAX_PROTOCOL_BYTES}"
        );
        let tls = self.client_tls();
        ensure!(
            self.ssl_mode.uses_tls() || !tls.is_configured(),
            "client TLS settings require sslMode prefer or require"
        );
        tls.validate()?;
        settings::validate_transport(
            self.ssl_mode,
            self.ssl_mode == TlsMode::Require,
            self.allow_remote_plaintext,
            &self.host,
        )?;
        self.progress()?;
        settings::validate_max_streams(self.max_streams)?;
        for (name, value) in [
            ("commandTimeoutMs", self.command_timeout_ms),
            ("connectTimeoutMs", self.connect_timeout_ms),
            ("shutdownTimeoutMs", self.shutdown_timeout_ms),
        ] {
            settings::validate_duration(name, value)?;
        }
        self.outputs.validate()?;
        ensure!(
            !self.routes.is_empty() || self.default_template.is_some(),
            "configure routes or defaultTemplate with at least one command template"
        );
        for template in self.templates() {
            drasi_template_common::validate_parameter_only(template)
                .context("MySQL command template")?;
        }
        Ok(())
    }

    /// Every configured, nonempty command template.
    pub fn templates(&self) -> impl Iterator<Item = &str> {
        self.located_templates()
            .into_iter()
            .map(|(_, template)| template)
            .filter(|template| !template.trim().is_empty())
    }

    /// Every configured template with a description of where it is.
    pub fn located_templates(&self) -> Vec<(String, &str)> {
        let mut routes: Vec<_> = self.routes.iter().collect();
        routes.sort_by(|left, right| left.0.cmp(right.0));
        routes
            .into_iter()
            .map(|(alias, query)| (format!("routes.{alias}"), query))
            .chain(
                self.default_template
                    .iter()
                    .map(|query| ("defaultTemplate".to_owned(), query)),
            )
            .flat_map(|(location, query)| {
                [&query.added, &query.updated, &query.deleted]
                    .into_iter()
                    .flatten()
                    .map(move |spec| (location.clone(), spec.template.as_str()))
            })
            .collect()
    }

    /// Checks that depend on the incoming edges: every route must name an
    /// output of this sink.
    pub fn validate_outputs(&self, outputs: &SinkOutputs) -> Result<()> {
        drasi_template_common::routing::validate_routes(
            self.routes.keys().map(String::as_str),
            outputs.aliases(),
        )?;
        Ok(())
    }

    /// The template for an output alias and operation, by the shared rule:
    /// the alias route, then its last dotted segment, then the default. The
    /// first configured template wins, even an empty one, which calls
    /// nothing.
    pub fn template(&self, alias: &str, operation: OperationType) -> Option<&str> {
        drasi_template_common::routing::select(
            &self.routes,
            self.default_template.as_ref(),
            alias,
            |config| config.spec(operation),
        )
        .map(|template| template.template.as_str())
    }

    /// The client TLS settings ([`ClientTls`]).
    pub fn client_tls(&self) -> ClientTls {
        ClientTls::new(
            self.tls_ca_pem.as_deref(),
            self.tls_client_certificate_pem.as_deref(),
            self.tls_client_private_key_pem.as_deref(),
        )
    }

    /// The validated cursor table (`table` lives in `database`).
    pub fn progress(&self) -> Result<delivery::ProgressTable> {
        delivery::ProgressTable::parse(&self.progress_table)
    }
}

/// The default `sslMode`: verified TLS.
fn default_ssl_mode() -> TlsMode {
    TlsMode::Require
}

/// Field descriptions, defaults and ranges published to hosts.
pub fn definition() -> drasi_plugin_sdk::ConfigDefinition {
    use drasi_plugin_sdk::{ConfigDefinition, ConfigOption as Field, ConfigType::*};
    use serde_json::json;
    let template = "An object with optional added, updated and deleted entries, each {\"template\": \"CALL proc({{param after.id}})\"}. Every value must use {{param <path>}}, which binds a positional ? parameter; plain {{x}}, raw {{{x}}}, {{json x}}, partials and decorators are rejected. if, unless, each and with may select or exclude a command.";
    // Constant declarations; `metadata_is_valid` proves they are accepted.
    ConfigDefinition::try_new([
        Field::new("host", String, false, "MySQL server host name or address. TLS verifies the certificate against this name.").default("localhost"),
        Field::new("port", Integer, false, "MySQL server port.").default(DEFAULT_PORT).minimum(1).maximum(65_535),
        Field::new("database", String, true, "Database that holds the procedures and the delivery progress table (letters, digits and underscores).").default_description("Required; no default."),
        Field::new("user", String, false, "MySQL account. Required unless the component binds activation credentials (an identity provider), which then supply the account at each Start.").default_description("Required unless activation credentials are bound."),
        Field::new("password", String, false, "Password for user. Ignored when activation credentials are bound.").secret().default_description("Empty."),
        TlsMode::option(default_ssl_mode(), settings::SSL_MODE_DETAIL),
        Field::new("allowRemotePlaintext", Boolean, false, settings::ALLOW_REMOTE_PLAINTEXT).default(false),
        Field::new("outputs", Object, false, "Optional aliases for incoming outputs: a map of alias to {component, port?}. Every incoming graph edge is accepted whether or not it is aliased; an unaliased output is named after its producing component. Routes are keyed by alias.").constraint(drasi_contracts::ConfigurationConstraint::output_aliases()),
        Field::new("routes", Object, false, &format!("Per-output-alias command templates. {template} A route key matches an alias or its last dotted segment.")).default(json!({})),
        Field::new("defaultTemplate", Object, false, &format!("Command templates used when no route matches. {template}")),
        Field::new("progressTable", String, false, "Destination cursor table (format 4, shared by the stored-procedure sinks), as table (in database) or schema.table, lowercase identifiers. Its dead-letter table <table>_dead_letter sits beside it. Created at Start when absent and the account may CREATE; otherwise both must be pre-created. Changing it is unsupported in place.").default(delivery::DEFAULT_PROGRESS_TABLE),
        Field::new("maxStreams", Integer, false, "Delivery streams (one per producer output and consumer) this component may hold in the progress table.").default(delivery::DEFAULT_MAX_STREAMS).minimum(1).maximum(u64::from(MAX_STREAMS)),
        Field::new("deliveryGuarantee", String, false, "exactlyOnce accepts only producers with a durable output identity (for example persistent queries). atLeastOnce also accepts producers with a volatile identity (for example in-memory queries): their outputs are delivered at least once, deduplicated within one producer run, and not resumed across a process restart. An incompatible producer is refused when the edge is configured.").default("exactlyOnce").allowed([json!("exactlyOnce"), json!("atLeastOnce")]),
        Field::on_permanent_failure(),
        Field::new("commandTimeoutMs", Integer, false, "Deadline for each SQL statement of an operation, including the procedure call. An expired statement retires (KILLs) the session and rolls the operation back.").default(DEFAULT_COMMAND_TIMEOUT_MS).minimum(1).maximum(MAX_DURATION_MS),
        Field::new("connectTimeoutMs", Integer, false, "Deadline for one connection attempt (TCP, TLS, authentication and session ownership check). A failed attempt is retried by the graph (delivery) or the host lifecycle policy (Start).").default(DEFAULT_CONNECT_TIMEOUT_MS).minimum(1).maximum(MAX_DURATION_MS),
        Field::new("shutdownTimeoutMs", Integer, false, "Bound on session cleanup in Stop and Dispose when the host gives no deadline, and on retiring a failed session during delivery.").default(DEFAULT_SHUTDOWN_TIMEOUT_MS).minimum(1).maximum(MAX_DURATION_MS),
        Field::new("maxProtocolBytes", Integer, false, "Largest MySQL protocol packet, which bounds one command and its parameters (and any result read).").default(DEFAULT_MAX_PROTOCOL_BYTES as u64).minimum(MIN_PROTOCOL_BYTES as i64).maximum(MAX_PROTOCOL_BYTES as u64),
    ]
    .into_iter()
    .chain(ClientTls::fields(
        "The default roots are the system roots. Requires sslMode require.",
        true,
    )))
    .expect("constant MySQL stored-procedure configuration")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Value {
        json!({
            "database": "test", "user": "u", "password": "p",
            "defaultTemplate": {"added": {"template": "CALL a({{param after.id}})"}}
        })
    }

    #[test]
    fn defaults_are_exact() -> Result<()> {
        let config = MySqlStoredProcConfig::parse(base())?;
        assert_eq!(
            serde_json::to_value(&config)?,
            json!({
                "host": "localhost", "port": 3306, "database": "test", "user": "u",
                "password": "p", "sslMode": "require",
                "defaultTemplate": {"added": {"template": "CALL a({{param after.id}})"}},
                "progressTable": "drasi_delivery_progress", "maxStreams": 4096,
                "deliveryGuarantee": "exactlyOnce", "onPermanentFailure": "stall",
                "commandTimeoutMs": 30000, "connectTimeoutMs": 10000, "shutdownTimeoutMs": 10000,
                "maxProtocolBytes": 8388608
            })
        );
        assert!(!format!("{config:?}").contains("\"p\""));
        Ok(())
    }

    #[test]
    fn delivery_guarantee_is_opt_in_and_camel_case() -> Result<()> {
        assert_eq!(
            MySqlStoredProcConfig::parse(base())?.delivery_guarantee,
            DeliveryGuarantee::ExactlyOnce
        );
        for (value, expected) in [
            ("exactlyOnce", DeliveryGuarantee::ExactlyOnce),
            ("atLeastOnce", DeliveryGuarantee::AtLeastOnce),
        ] {
            let mut config = base();
            config["deliveryGuarantee"] = json!(value);
            let parsed = MySqlStoredProcConfig::parse(config)?;
            assert_eq!(parsed.delivery_guarantee, expected);
            assert_eq!(serde_json::to_value(&parsed)?["deliveryGuarantee"], value);
        }
        for invalid in [json!("at_least_once"), json!("AtLeastOnce"), json!(true)] {
            let mut config = base();
            config["deliveryGuarantee"] = invalid;
            assert!(MySqlStoredProcConfig::parse(config).is_err());
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_fields_and_retired_keys() {
        for field in [
            json!({"port": 0}),
            json!({"database": "bad-name"}),
            json!({"user": ""}),
            json!({"sslMode": "disable", "tlsCaPem": "pem-without-ssl"}),
            json!({"tlsCaPem": ""}),
            json!({"tlsCaPem": "not pem"}),
            json!({"tlsClientCertificatePem": "not pem"}),
            json!({"tlsClientPrivateKeyPem": "not pem"}),
            json!({"host": "db.example", "sslMode": "disable"}),
            json!({"hostname": "localhost"}),
            json!({"ssl": false}),
            json!({"progressTable": "bad table"}),
            json!({"progressTable": ""}),
            json!({"progressTable": "x".repeat(52)}),
            json!({"maxStreams": 0}),
            json!({"connectRetryAttempts": 3}),
            json!({"commandTimeoutMs": 0}),
            json!({"connectTimeoutMs": 0}),
            json!({"shutdownTimeoutMs": 0}),
            json!({"reconnectBudgetMs": 1000}),
            json!({"onPermanentFailure": "deadLetter"}),
            json!({"maxProtocolBytes": 100}),
            json!({"maxProtocolBytes": (64 << 20) + 1}),
            json!({"retry_attempts": 3}),
            json!({"command_timeout_ms": 3}),
            json!({"default_template": {}}),
            json!({"max_protocol_bytes": 1024}),
            json!({"defaultTemplate": null, "routes": {}}),
            json!({"defaultTemplate": {"adedd": {"template": "CALL x()"}}}),
            json!({"defaultTemplate": {"added": {"templat": "CALL x()"}}}),
            json!({"defaultTemplate": {"added": {"template": "CALL x('{{after.name}}')"}}}),
            json!({"defaultTemplate": {"added": {"template": "CALL x({{json after}})"}}}),
            json!({"defaultTemplate": {"added": {"template": "CALL x({{{after.name}}})"}}}),
            json!({"defaultTemplate": {"added": {"template": "CALL {{param after.proc}}x({{> partial}})"}}}),
            json!({"defaultTemplate": {"added": {"template": "CALL x({{param after.id)"}}}),
        ] {
            let mut value = base();
            for (key, field) in field.as_object().unwrap() {
                value[key] = field.clone();
            }
            assert!(
                MySqlStoredProcConfig::parse(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn activation_credentials_permit_an_empty_account() -> Result<()> {
        let mut value = base();
        value.as_object_mut().unwrap().remove("user");
        value.as_object_mut().unwrap().remove("password");
        assert!(MySqlStoredProcConfig::parse(value.clone()).is_err());
        MySqlStoredProcConfig::parse_with_activation_credentials(value, true)?;
        Ok(())
    }

    #[test]
    fn control_flow_with_parameters_is_accepted() -> Result<()> {
        let mut value = base();
        value["defaultTemplate"]["updated"] = json!({
            "template": "{{#if after.active}}CALL on({{param after.id}}){{else}}CALL off({{param after.id}}){{/if}}"
        });
        MySqlStoredProcConfig::parse(value)?;
        Ok(())
    }
}
