// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The flat reaction configuration: one camelCase object. `password` and
//! `tlsClientPrivateKeyPem` are top-level secret fields; templates, routes and
//! every other field are inspectable.

use anyhow::{ensure, Result};
use drasi_network_common::client_tls::ClientTls;
pub use drasi_network_common::client_tls::TlsMode;
use drasi_plugin_sdk::contracts::{
    DeliveryGuarantee, OutputAliases, PermanentFailurePolicy, ReactionOutputs, RefusesSetting,
    SecretString,
};
use drasi_postgres_common::storedproc::session::{
    ProgressTable, DEFAULT_MAX_STREAMS, DEFAULT_PROGRESS_TABLE, MAX_STREAMS_LIMIT,
};
use drasi_reaction_common::OperationType;
use drasi_storedproc_common::{settings, Commands};
use drasi_template_common::Placeholder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

/// Default `host`.
pub const DEFAULT_HOST: &str = "localhost";
/// Default `port`.
pub const DEFAULT_PORT: u16 = 5432;
/// Default `commandTimeoutMs`.
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 30_000;
/// Default `connectTimeoutMs`.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = settings::DEFAULT_CONNECT_TIMEOUT_MS;
/// Default `shutdownTimeoutMs`.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = settings::DEFAULT_SHUTDOWN_TIMEOUT_MS;
/// Upper bound on the connect and shutdown durations.
pub const MAX_DURATION_MS: u64 = settings::MAX_DURATION_MS;
/// `statement_timeout` is a 32-bit millisecond setting.
pub const MAX_COMMAND_TIMEOUT_MS: u64 = i32::MAX as u64;
/// Largest accepted credential field.
pub const MAX_CREDENTIAL_BYTES: usize = 4096;

/// One operation's command template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandSpec {
    /// Parameter-only Handlebars SQL. Empty means "no command" for this
    /// operation and stops the fallback to a less specific route.
    pub template: String,
}

/// Commands for the three routed operations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandRoute {
    /// The template for an added element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<CommandSpec>,
    /// The template for an updated element (a replacement or a patch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<CommandSpec>,
    /// The template for a deleted element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<CommandSpec>,
}

impl CommandRoute {
    fn select(&self, operation: OperationType) -> Option<&CommandSpec> {
        match operation {
            OperationType::Add => self.added.as_ref(),
            OperationType::Update => self.updated.as_ref(),
            OperationType::Delete => self.deleted.as_ref(),
        }
    }

    fn specs(&self) -> impl Iterator<Item = &CommandSpec> {
        [&self.added, &self.updated, &self.deleted]
            .into_iter()
            .flatten()
    }
}

/// Returns the default `sslMode`: verified TLS.
fn default_ssl_mode() -> TlsMode {
    TlsMode::Require
}

fn default_host() -> String {
    DEFAULT_HOST.into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_progress_table() -> String {
    DEFAULT_PROGRESS_TABLE.into()
}
fn default_max_streams() -> u32 {
    DEFAULT_MAX_STREAMS
}
fn default_command_timeout_ms() -> u64 {
    DEFAULT_COMMAND_TIMEOUT_MS
}
fn default_connect_timeout_ms() -> u64 {
    DEFAULT_CONNECT_TIMEOUT_MS
}
fn default_shutdown_timeout_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}
fn is_false(value: &bool) -> bool {
    !*value
}

/// The PostgreSQL stored-procedure reaction configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostgresStoredProcReactionConfig {
    /// PostgreSQL host name or address. TLS verifies the certificate against this name.
    #[serde(default = "default_host")]
    pub host: String,
    /// PostgreSQL port.
    #[serde(default = "default_port")]
    pub port: u16,
    /// Database that holds the procedures and the progress table.
    pub database: String,
    /// Login role. Replaced for one activation by host activation credentials.
    pub user: String,
    /// Optional when the host supplies activation credentials.
    #[serde(default, skip_serializing_if = "SecretString::is_empty")]
    pub password: SecretString,
    /// Verified TLS (`require`, the default) or plaintext (`disable`), which
    /// is refused for a non-loopback host unless `allowRemotePlaintext` is
    /// set. `prefer` is refused.
    #[serde(default = "default_ssl_mode")]
    pub ssl_mode: TlsMode,
    /// Whether `sslMode: disable` is allowed for a non-loopback host.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_remote_plaintext: bool,
    /// Additional CA certificates (PEM) trusted when verifying the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// PEM key (PKCS#8, PKCS#1 or SEC1) for `tlsClientCertificatePem`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
    /// The derived `inputLabels` setting, which DrasiLib fills from the graph
    /// definition's input labels; an author never writes it. Maps each label
    /// to the output it names, `{component, port}`.
    #[serde(default)]
    pub outputs: OutputAliases,
    /// Per-output-alias commands: {alias: {added?, updated?, deleted?: {template}}}. A key matches
    /// the full alias or its last dotted segment.
    #[serde(default)]
    pub routes: BTreeMap<String, CommandRoute>,
    /// Commands used when no route supplies the operation: {added?, updated?, deleted?:
    /// {template}}.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<CommandRoute>,
    /// Destination cursor table, as table (in schema public) or schema.table, lowercase
    /// identifiers. Its dead-letter table `<table>_dead_letter` sits beside it. Shared by several
    /// subscribers; each owns only its rows. Changing it is unsupported in place.
    #[serde(default = "default_progress_table")]
    pub progress_table: String,
    /// Destination cursor rows (producer streams) this subscriber may own.
    #[serde(default = "default_max_streams")]
    pub max_streams: u32,
    /// `exactlyOnce` (default) accepts only producers with persistent
    /// progress; `atLeastOnce` also accepts in-memory queries.
    #[serde(default)]
    pub delivery_guarantee: DeliveryGuarantee,
    /// `stall` (default) or `skip`: a skipped operation is recorded in the
    /// dead-letter table atomically with the cursor advance.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
    /// Server statement_timeout for each command; the client waits this long plus a 5 second grace
    /// before discarding the connection.
    #[serde(default = "default_command_timeout_ms")]
    pub command_timeout_ms: u64,
    /// Deadline for one connection attempt (TCP, TLS and authentication).
    #[serde(default = "default_connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    /// Bound on closing the connection at Stop and Dispose when the host gives no earlier deadline.
    #[serde(default = "default_shutdown_timeout_ms")]
    pub shutdown_timeout_ms: u64,
}

fn command_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "added": {"type": "object", "additionalProperties": false, "required": ["template"], "properties": {"template": {"type": "string"}}},
            "updated": {"type": "object", "additionalProperties": false, "required": ["template"], "properties": {"template": {"type": "string"}}},
            "deleted": {"type": "object", "additionalProperties": false, "required": ["template"], "properties": {"template": {"type": "string"}}}
        }
    })
}

impl PostgresStoredProcReactionConfig {
    /// Returns the field descriptions, defaults and ranges published to hosts.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        use drasi_plugin_sdk::contracts::ConfigurationConstraint as Constraint;
        use drasi_plugin_sdk::{config::Field, config::ValueType::*};
        // Constant declarations; the factory tests prove they are accepted.
        settings::marked(
            [
            Field::new("host", String, false, "PostgreSQL host name or address. TLS verifies the certificate against this name.").default(DEFAULT_HOST),
            Field::new("port", Integer, false, "PostgreSQL port.").default(DEFAULT_PORT).minimum(1).maximum(u16::MAX as u64),
            Field::new("database", String, true, "Database that holds the procedures and the progress table.").default_description("Required; no default."),
            Field::new("user", String, true, "Login role. Replaced for one activation by host activation credentials.").default_description("Required; no default."),
            Field::new("password", String, false, "Password of user. Replaced for one activation by host activation credentials.").secret().default_description("Empty."),
            settings::ssl_mode_option(),
            Field::new("allowRemotePlaintext", Boolean, false, settings::ALLOW_REMOTE_PLAINTEXT).default(false),
            Field::new("outputs", Object, false, "The derived `inputLabels` setting: DrasiLib fills it from the graph definition's inputs, mapping each input's label (its `as`, or the producer's name) to {component, port}, and refuses a definition that writes it. A host that builds the configuration outside a definition supplies it; an output it leaves out is named after its producing component. The label names the output in routes and the template context.").default(json!({})).constraint(Constraint::output_aliases()),
            Field::new("routes", Object, false, "Per-output-alias commands: {alias: {added?, updated?, deleted?: {template}}}. A key matches the full alias or its last dotted segment.").default(json!({})).try_constraint(Constraint::input_label_keys(command_schema())),
            Field::new("defaultTemplate", Object, false, "Commands used when no route supplies the operation: {added?, updated?, deleted?: {template}}.").try_constraint(Constraint::try_new(command_schema())),
            Field::new("progressTable", String, false, "Destination cursor table, as table (in schema public) or schema.table, lowercase identifiers. Its dead-letter table <table>_dead_letter sits beside it. Shared by several subscribers; each owns only its rows. Changing it is unsupported in place.").default(DEFAULT_PROGRESS_TABLE),
            Field::new("maxStreams", Integer, false, "Destination cursor rows (producer streams) this subscriber may own.").default(DEFAULT_MAX_STREAMS).minimum(1).maximum(MAX_STREAMS_LIMIT as u64),
            Field::new("deliveryGuarantee", String, false, "exactlyOnce accepts only producers with a durable output identity (for example persistent queries). atLeastOnce also accepts producers with a volatile identity (for example in-memory queries): their outputs are delivered at least once, deduplicated within one producer run, and not resumed across a process restart. An incompatible producer is refused when the edge is configured.").default(json!(DeliveryGuarantee::ExactlyOnce)).allowed([json!(DeliveryGuarantee::ExactlyOnce), json!(DeliveryGuarantee::AtLeastOnce)]),
            Field::on_permanent_failure(),
            Field::new("commandTimeoutMs", Integer, false, "Server statement_timeout for each command; the client waits this long plus a 5 second grace before discarding the connection.").default(DEFAULT_COMMAND_TIMEOUT_MS).minimum(1).maximum(MAX_COMMAND_TIMEOUT_MS),
            Field::new("connectTimeoutMs", Integer, false, "Deadline for one connection attempt (TCP, TLS and authentication).").default(DEFAULT_CONNECT_TIMEOUT_MS).minimum(1).maximum(MAX_DURATION_MS),
            Field::new("shutdownTimeoutMs", Integer, false, "Bound on closing the connection at Stop and Dispose when the host gives no earlier deadline.").default(DEFAULT_SHUTDOWN_TIMEOUT_MS).minimum(1).maximum(MAX_DURATION_MS),
        ]
        .into_iter()
        .chain(ClientTls::fields(
            "The default roots are the system roots. Requires sslMode require.",
            true,
        )),
            |_| None,
        )
    }

    /// Deserializes and validates everything that does not depend on the
    /// graph's incoming edges, including template compilation.
    pub fn parse(value: Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    /// Checks everything that does not depend on the graph's incoming edges,
    /// including template compilation.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting or template.
    pub fn validate(&self) -> Result<()> {
        for (name, present) in [
            ("host", !self.host.is_empty()),
            ("port", self.port > 0),
            ("database", !self.database.is_empty()),
            ("user", !self.user.is_empty()),
        ] {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                present,
                name,
                format!("PostgreSQL {name} is required"),
            )?;
        }
        for (name, value) in [
            ("host", self.host.as_str()),
            ("database", &self.database),
            ("user", &self.user),
            ("password", self.password.expose()),
        ] {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(!value.contains('\0') && value.len() <= MAX_CREDENTIAL_BYTES, name, format!("PostgreSQL {name} must not contain NUL and must be at most {MAX_CREDENTIAL_BYTES} bytes"))?;
        }
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_COMMAND_TIMEOUT_MS).contains(&self.command_timeout_ms),
            "commandTimeoutMs",
            format!("commandTimeoutMs must be in 1..={MAX_COMMAND_TIMEOUT_MS}"),
        )?;
        settings::validate_duration("connectTimeoutMs", self.connect_timeout_ms)?;
        settings::validate_duration("shutdownTimeoutMs", self.shutdown_timeout_ms)?;
        settings::validate_max_streams(self.max_streams)?;
        self.table().at_setting("progressTable")?;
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
        self.outputs.validate().at_setting("outputs")?;
        let commands = Commands::compile(Placeholder::Dollar, self.templates())?;
        ensure!(
            !commands.is_empty(),
            "PostgreSQL reaction requires at least one nonempty stored-procedure template"
        );
        Ok(())
    }

    /// Returns every configured template with a description of where it is.
    pub fn templates(&self) -> Vec<(String, &str)> {
        self.routes
            .iter()
            .map(|(alias, route)| (format!("routes.{alias}"), route))
            .chain(
                self.default_template
                    .iter()
                    .map(|route| ("defaultTemplate".to_owned(), route)),
            )
            .flat_map(|(location, route)| {
                route
                    .specs()
                    .map(move |spec| (location.clone(), spec.template.as_str()))
            })
            .collect()
    }

    /// Returns the template for an output alias and operation, by the shared
    /// rule (`drasi_template_common::routing`): full alias, then
    /// its last dotted segment, then the default, per operation. The first
    /// configured spec wins, even an empty one, which calls nothing.
    pub fn template(&self, alias: &str, operation: OperationType) -> Option<&str> {
        drasi_template_common::routing::select(
            &self.routes,
            self.default_template.as_ref(),
            alias,
            |route| route.select(operation),
        )
        .map(|spec| spec.template.as_str())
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

    /// Returns the validated destination cursor table.
    ///
    /// # Errors
    ///
    /// Returns an error if `progressTable` is not a valid table name.
    pub fn table(&self) -> Result<ProgressTable> {
        ProgressTable::parse(&self.progress_table)
    }

    /// Returns `commandTimeoutMs` as a duration.
    pub fn command_timeout(&self) -> Duration {
        Duration::from_millis(self.command_timeout_ms)
    }

    /// Returns the client-side bound on one command: the server timeout plus a grace
    /// so the server's own cancellation (a clean rollback) normally wins.
    pub fn client_command_timeout(&self) -> Duration {
        self.command_timeout() + Duration::from_secs(5)
    }

    /// Returns `connectTimeoutMs` as a duration.
    pub fn connect_timeout(&self) -> Duration {
        Duration::from_millis(self.connect_timeout_ms)
    }

    /// Returns `shutdownTimeoutMs` as a duration.
    pub fn shutdown_timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms)
    }
}
