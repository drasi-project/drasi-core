// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Published configuration of `drasi.reaction/mysql-storedproc`: one flat camelCase
//! object.
//!
//! Every check that does not need the graph's incoming edges lives here.
//! Serialization returns secrets because `configuration()` is the
//! persistence hook; `Debug` never prints them.

use anyhow::{ensure, Context, Result};
use drasi_mysql_common::storedproc::session;
use drasi_network_common::client_tls::ClientTls;
pub use drasi_network_common::client_tls::TlsMode;
use drasi_plugin_sdk::contracts::RefusesSetting;
use drasi_plugin_sdk::contracts::{
    DeliveryGuarantee, OutputAliases, PermanentFailurePolicy, ReactionOutputs, SecretString,
};
use drasi_reaction_common::{OperationType, RouteTemplates};
use drasi_storedproc_common::settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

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
    session::DEFAULT_PROGRESS_TABLE.into()
}
fn max_streams() -> u32 {
    session::DEFAULT_MAX_STREAMS
}

/// Settings of the MySQL stored-procedure reaction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MySqlStoredProcReactionConfig {
    /// MySQL server host name or address. TLS verifies the certificate against this name.
    #[serde(default = "host")]
    pub host: String,
    /// MySQL server port.
    #[serde(default = "port")]
    pub port: u16,
    /// Database that holds the procedures and the delivery progress table (letters, digits and
    /// underscores).
    pub database: String,
    /// Empty when activation credentials supply the account.
    #[serde(default)]
    pub user: String,
    /// Empty when activation credentials supply the account.
    #[serde(default)]
    pub password: SecretString,
    /// Verified TLS (`require`, the default) or plaintext (`disable`), which
    /// is refused for a non-loopback host unless `allowRemotePlaintext` is
    /// set. `prefer` is refused.
    #[serde(default = "default_ssl_mode")]
    pub ssl_mode: TlsMode,
    /// Whether `sslMode: disable` is allowed for a non-loopback host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_remote_plaintext: bool,
    /// Additional CA certificates (PEM) trusted when verifying the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Private key (PEM) of the client certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
    /// The derived `inputLabels` setting, which DrasiLib fills from the graph
    /// definition's input labels; an author never writes it. Maps each label
    /// to the output it names, `{component, port}`.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    /// Per-output-alias command templates; a route may also name the last
    /// dotted segment of an alias.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub routes: HashMap<String, RouteTemplates>,
    /// Command templates used when no route matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<RouteTemplates>,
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
    /// Deadline for each SQL statement of an operation, including the procedure call. An expired
    /// statement retires (KILLs) the session and rolls the operation back.
    #[serde(default = "command_timeout")]
    pub command_timeout_ms: u64,
    /// Deadline for one connection attempt (TCP, TLS, authentication and session ownership check).
    /// A failed attempt is retried by the graph (delivery) or the host lifecycle policy (Start).
    #[serde(default = "connect_timeout")]
    pub connect_timeout_ms: u64,
    /// Bound on session cleanup in Stop and Dispose when the host gives no deadline, and on
    /// retiring a failed session during delivery.
    #[serde(default = "shutdown_timeout")]
    pub shutdown_timeout_ms: u64,
    /// Largest MySQL protocol packet, which bounds one command and its parameters (and any result
    /// read).
    #[serde(default = "protocol_bytes")]
    pub max_protocol_bytes: usize,
}

/// Template keys accepted inside `routes.<alias>` and `defaultTemplate`.
const OPERATIONS: [&str; 3] = ["added", "updated", "deleted"];

/// `RouteTemplates` flattens an extension and so accepts unknown keys; reject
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
        check(default, "defaultTemplate").at_setting("defaultTemplate")?;
    }
    if let Some(routes) = value.get("routes") {
        for (alias, config) in routes.as_object().context("routes must be an object")? {
            let route = format!("routes.{alias}");
            check(config, &route).at_setting(&route)?;
        }
    }
    Ok(())
}

impl MySqlStoredProcReactionConfig {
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

    /// Checks everything that does not depend on the graph's incoming edges,
    /// requiring a configured account.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting or template.
    pub fn validate(&self) -> Result<()> {
        self.validate_with_activation_credentials(false)
    }

    /// As [`Self::validate`]; `credentials_bound` permits an empty account
    /// because activation credentials supply it at Start.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting or template.
    pub fn validate_with_activation_credentials(&self, credentials_bound: bool) -> Result<()> {
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.host.trim().is_empty(),
            "host",
            "host is required",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.port != 0,
            "port",
            "port must be in 1..=65535",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            drasi_mysql_common::is_valid_identifier(&self.database) && self.database.len() <= 64,
            "database",
            "database must be a MySQL identifier of letters, digits and underscores (at most 64)",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            credentials_bound || !self.user.is_empty(),
            "user",
            "user is required unless activation credentials are bound",
        )?;
        ensure!(
            [
                &self.host,
                &self.database,
                &self.user,
                self.password.expose()
            ]
            .iter()
            .all(|value| !value.contains('\0') && value.len() <= 4096),
            "connection settings must not contain NUL and must be at most 4096 bytes"
        );
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (MIN_PROTOCOL_BYTES..=MAX_PROTOCOL_BYTES).contains(&self.max_protocol_bytes),
            "maxProtocolBytes",
            format!("maxProtocolBytes must be in {MIN_PROTOCOL_BYTES}..={MAX_PROTOCOL_BYTES}"),
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.ssl_mode != TlsMode::Prefer,
            "sslMode",
            settings::PREFER_REFUSED,
        )?;
        let tls = self.client_tls();
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.ssl_mode == TlsMode::Require || !tls.is_configured(),
            "sslMode",
            "client TLS settings require sslMode require",
        )?;
        tls.validate()?;
        settings::validate_transport(
            self.ssl_mode == TlsMode::Require,
            self.allow_remote_plaintext,
            &self.host,
        )?;
        self.progress().at_setting("progressTable")?;
        settings::validate_max_streams(self.max_streams)?;
        for (name, value) in [
            ("commandTimeoutMs", self.command_timeout_ms),
            ("connectTimeoutMs", self.connect_timeout_ms),
            ("shutdownTimeoutMs", self.shutdown_timeout_ms),
        ] {
            settings::validate_duration(name, value)?;
        }
        self.outputs.validate().at_setting("outputs")?;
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

    /// Returns every configured, nonempty command template.
    pub fn templates(&self) -> impl Iterator<Item = &str> {
        self.located_templates()
            .into_iter()
            .map(|(_, template)| template)
            .filter(|template| !template.trim().is_empty())
    }

    /// Returns every configured template with a description of where it is.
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

    /// Runs the checks that depend on the incoming edges: every route must name an
    /// output of this reaction.
    pub fn validate_outputs(&self, outputs: &ReactionOutputs) -> Result<()> {
        drasi_template_common::routing::validate_routes(
            self.routes.keys().map(String::as_str),
            outputs.aliases(),
        )
        .at_setting("routes")
    }

    /// Returns the template for an output alias and operation, by the shared rule:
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

    /// Returns the client TLS settings ([`ClientTls`]).
    pub fn client_tls(&self) -> ClientTls {
        ClientTls::new(
            self.tls_ca_pem.as_deref(),
            self.tls_client_certificate_pem.as_deref(),
            self.tls_client_private_key_pem
                .as_ref()
                .map(SecretString::expose),
        )
    }

    /// Returns the validated cursor table (`table` lives in `database`).
    pub fn progress(&self) -> Result<session::ProgressTable> {
        session::ProgressTable::parse(&self.progress_table)
    }
}

/// Returns the default `sslMode`: verified TLS.
fn default_ssl_mode() -> TlsMode {
    TlsMode::Require
}

/// Returns the field descriptions, defaults and ranges published to hosts.
pub fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::{config::Field, config::ValueType::*};
    use serde_json::json;
    let template = "An object with optional added, updated and deleted entries, each {\"template\": \"CALL proc({{param after.id}})\"}. Every value must use {{param <path>}}, which binds a positional ? parameter; plain {{x}}, raw {{{x}}}, {{json x}}, partials and decorators are rejected. if, unless, each and with may select or exclude a command.";
    // Constant declarations; `metadata_is_valid` proves they are accepted.
    settings::marked(
            [
        Field::new("host", String, false, "MySQL server host name or address. TLS verifies the certificate against this name.").default("localhost"),
        Field::new("port", Integer, false, "MySQL server port.").default(DEFAULT_PORT).minimum(1).maximum(65_535),
        Field::new("database", String, true, "Database that holds the procedures and the delivery progress table (letters, digits and underscores).").default_description("Required; no default."),
        Field::new("user", String, false, "MySQL account. Required unless the component binds activation credentials (an identity provider), which then supply the account at each Start.").default_description("Required unless activation credentials are bound."),
        Field::new("password", String, false, "Password for user. Ignored when activation credentials are bound.").secret().default_description("Empty."),
        settings::ssl_mode_option(),
        Field::new("allowRemotePlaintext", Boolean, false, settings::ALLOW_REMOTE_PLAINTEXT).default(false),
        Field::new("outputs", Object, false, "The derived `inputLabels` setting: DrasiLib fills it from the graph definition's inputs, mapping each input's label (its `as`, or the producer's name) to {component, port}, and refuses a definition that writes it. A host that builds the configuration outside a definition supplies it; an output it leaves out is named after its producing component. The label names the output in routes and the template context.").constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::output_aliases()),
        Field::new("routes", Object, false, &format!("Per-output-alias command templates. {template} A route key matches an alias or its last dotted segment.")).default(json!({})).try_constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::input_label_keys(json!({}))),
        Field::new("defaultTemplate", Object, false, &format!("Command templates used when no route matches. {template}")),
        Field::new("progressTable", String, false, "Destination cursor table (format 4, shared by the stored-procedure reactions), as table (in database) or schema.table, lowercase identifiers. Its dead-letter table <table>_dead_letter sits beside it. Created at Start when absent and the account may CREATE; otherwise both must be pre-created. Changing it is unsupported in place.").default(session::DEFAULT_PROGRESS_TABLE),
        Field::new("maxStreams", Integer, false, "Delivery streams (one per producer output and subscriber) this component may hold in the progress table.").default(session::DEFAULT_MAX_STREAMS).minimum(1).maximum(u64::from(MAX_STREAMS)),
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
    )),
            |field| {
            (field == "maxProtocolBytes").then_some(drasi_plugin_sdk::contracts::ChangeClass::Runtime)
        },
        )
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
        let config = MySqlStoredProcReactionConfig::parse(base())?;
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
            MySqlStoredProcReactionConfig::parse(base())?.delivery_guarantee,
            DeliveryGuarantee::ExactlyOnce
        );
        for (value, expected) in [
            ("exactlyOnce", DeliveryGuarantee::ExactlyOnce),
            ("atLeastOnce", DeliveryGuarantee::AtLeastOnce),
        ] {
            let mut config = base();
            config["deliveryGuarantee"] = json!(value);
            let parsed = MySqlStoredProcReactionConfig::parse(config)?;
            assert_eq!(parsed.delivery_guarantee, expected);
            assert_eq!(serde_json::to_value(&parsed)?["deliveryGuarantee"], value);
        }
        for invalid in [json!("at_least_once"), json!("AtLeastOnce"), json!(true)] {
            let mut config = base();
            config["deliveryGuarantee"] = invalid;
            assert!(MySqlStoredProcReactionConfig::parse(config).is_err());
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
                MySqlStoredProcReactionConfig::parse(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn activation_credentials_permit_an_empty_account() -> Result<()> {
        let mut value = base();
        value.as_object_mut().unwrap().remove("user");
        value.as_object_mut().unwrap().remove("password");
        assert!(MySqlStoredProcReactionConfig::parse(value.clone()).is_err());
        MySqlStoredProcReactionConfig::parse_with_activation_credentials(value, true)?;
        Ok(())
    }

    #[test]
    fn control_flow_with_parameters_is_accepted() -> Result<()> {
        let mut value = base();
        value["defaultTemplate"]["updated"] = json!({
            "template": "{{#if after.active}}CALL on({{param after.id}}){{else}}CALL off({{param after.id}}){{/if}}"
        });
        MySqlStoredProcReactionConfig::parse(value)?;
        Ok(())
    }
}
