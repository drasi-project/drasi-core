// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration of `drasi.reaction/mssql-storedproc`: fields, published defaults and
//! every check that does not need the graph's incoming edges.
//!
//! The reaction owns this struct; it does not reuse the source's settings
//! (`CdcSettings`). Unknown fields are rejected. `password` is the only
//! secret and never prints through `Debug`; serialization returns it because
//! `configuration()` is the persistence hook.

use anyhow::{bail, ensure, Result};
use drasi_network_common::client_tls::ClientTls;
use drasi_plugin_sdk::contracts::{
    DeliveryGuarantee, OutputAliases, PermanentFailurePolicy, ReactionOutputs, SecretString,
};
use drasi_reaction_common::{OperationType, RouteTemplates};
pub use drasi_storedproc_common::cursor::ProgressTable;
use drasi_storedproc_common::{settings, Commands};
use drasi_template_common::Placeholder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

/// Default SQL Server TCP port.
pub const DEFAULT_PORT: u16 = 1433;
/// Default destination cursor table (in schema `dbo`).
pub const DEFAULT_PROGRESS_TABLE: &str = drasi_storedproc_common::cursor::DEFAULT_PROGRESS_TABLE;
/// Default number of delivery streams one reaction may keep in the cursor table.
pub const DEFAULT_MAX_STREAMS: u32 = drasi_storedproc_common::cursor::DEFAULT_MAX_STREAMS;
/// Upper bound on `maxStreams`.
pub const MAX_MAX_STREAMS: u32 = drasi_storedproc_common::cursor::MAX_STREAMS_LIMIT;
/// Default per-round-trip command timeout.
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 30_000;
/// Upper bound on `commandTimeoutMs`.
pub const MAX_COMMAND_TIMEOUT_MS: u64 = 3_600_000;
/// Default TCP, TLS and login deadline.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 15_000;
/// Upper bound on `connectTimeoutMs`.
pub const MAX_CONNECT_TIMEOUT_MS: u64 = 300_000;
/// Default bound on closing the connection at Stop and Dispose.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = settings::DEFAULT_SHUTDOWN_TIMEOUT_MS;

fn port() -> u16 {
    DEFAULT_PORT
}
fn progress_table() -> String {
    DEFAULT_PROGRESS_TABLE.to_owned()
}
fn max_streams() -> u32 {
    DEFAULT_MAX_STREAMS
}
fn command_timeout_ms() -> u64 {
    DEFAULT_COMMAND_TIMEOUT_MS
}
fn connect_timeout_ms() -> u64 {
    DEFAULT_CONNECT_TIMEOUT_MS
}
fn shutdown_timeout_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}

/// TDS encryption, shared with the SQL Server source
/// (`drasi_mssql_common::client`). `required` is the default.
pub use drasi_mssql_common::client::Encryption;

/// Settings of the SQL Server stored-procedure reaction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MsSqlStoredProcReactionConfig {
    /// SQL Server host name or IP address. Also the endpoint passed to an activation identity
    /// provider.
    pub host: String,
    /// SQL Server TCP port.
    #[serde(default = "port")]
    pub port: u16,
    /// Database that holds the procedures and the progress table.
    pub database: String,
    /// SQL authentication login. Required unless an activation identity is bound, which supplies
    /// the login (or an Entra ID access token) at each start.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// SQL authentication password. Required unless an activation identity is bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretString>,
    /// required encrypts the session and verifies the server certificate. loginOnly encrypts only
    /// the login packet and disabled sends everything in plaintext; both log a warning.
    #[serde(default)]
    pub encryption: Encryption,
    /// Skip server certificate validation (testing only; logs a warning). Mutually exclusive with
    /// tlsCaPem.
    #[serde(default)]
    pub trust_server_certificate: bool,
    /// Additional CA certificates (PEM) trusted when verifying the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Host name expected in the server certificate when it differs from host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name_in_certificate: Option<String>,
    /// Destination cursor table (format 4, shared by the stored-procedure reactions), as table (in
    /// schema dbo) or schema.table, lowercase identifiers. Its dead-letter table
    /// `<table>_dead_letter` sits beside it. Created at start when missing; see CONFIGURATION.md for
    /// grants. Changing it is unsupported in place.
    #[serde(default = "progress_table")]
    pub progress_table: String,
    /// Delivery streams this reaction may keep in the progress table (one per producer output).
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
    /// The derived `inputLabels` setting, which DrasiLib fills from the graph
    /// definition's input labels; an author never writes it. Maps each label
    /// to the output it names, `{component, port}`.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    /// Per-output-alias command templates: {alias: {added?, updated?, deleted?: {template}}}. A
    /// route may also name the last dotted segment of an alias.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub routes: HashMap<String, RouteTemplates>,
    /// Command templates used when no route matches: {added?, updated?, deleted?: {template}}. At
    /// least one template must be configured across routes and defaultTemplate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<RouteTemplates>,
    /// Deadline for each server round trip of a delivery statement (never for a whole input). An
    /// expired command drops the connection.
    #[serde(default = "command_timeout_ms")]
    pub command_timeout_ms: u64,
    /// Deadline for TCP, TLS and login of one connection attempt.
    #[serde(default = "connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    /// Bound on closing the connection at Stop and Dispose when the host gives no earlier deadline.
    #[serde(default = "shutdown_timeout_ms")]
    pub shutdown_timeout_ms: u64,
}

impl MsSqlStoredProcReactionConfig {
    /// Returns the field descriptions, defaults and ranges published to hosts.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        use drasi_plugin_sdk::{config::Field, config::ValueType::*};
        use serde_json::json;
        // Constant declarations; `metadata_is_valid` proves they are accepted.
        settings::marked(
            [
            Field::new("host", String, true, "SQL Server host name or IP address. Also the endpoint passed to an activation identity provider.").default_description("Required; no default."),
            Field::new("port", Integer, false, "SQL Server TCP port.").default(DEFAULT_PORT).minimum(1).maximum(u16::MAX as u64),
            Field::new("database", String, true, "Database that holds the procedures and the progress table.").default_description("Required; no default."),
            Field::new("user", String, false, "SQL authentication login. Required unless an activation identity is bound, which supplies the login (or an Entra ID access token) at each start.").default_description("None; required without an identity binding."),
            Field::new("password", String, false, "SQL authentication password. Required unless an activation identity is bound.").secret(),
            Field::new("encryption", String, false, "required encrypts the session and verifies the server certificate. loginOnly encrypts only the login packet and disabled sends everything in plaintext; both log a warning.").default(json!(Encryption::Required)).allowed([json!(Encryption::Required), json!(Encryption::LoginOnly), json!(Encryption::Disabled)]),
            Field::new("trustServerCertificate", Boolean, false, "Skip server certificate validation (testing only; logs a warning). Mutually exclusive with tlsCaPem.").default(false),
            Field::new("hostNameInCertificate", String, false, "Host name expected in the server certificate when it differs from host.").default_description("The value of host."),
            Field::new("progressTable", String, false, "Destination cursor table (format 4, shared by the stored-procedure reactions), as table (in schema dbo) or schema.table, lowercase identifiers. Its dead-letter table <table>_dead_letter sits beside it. Created at start when missing; see CONFIGURATION.md for grants. Changing it is unsupported in place.").default(DEFAULT_PROGRESS_TABLE),
            Field::new("maxStreams", Integer, false, "Delivery streams this reaction may keep in the progress table (one per producer output).").default(DEFAULT_MAX_STREAMS).minimum(1).maximum(MAX_MAX_STREAMS as u64),
            Field::new("deliveryGuarantee", String, false, "exactlyOnce accepts only producers with a durable output identity (for example persistent queries). atLeastOnce also accepts producers with a volatile identity (for example in-memory queries): their outputs are delivered at least once, deduplicated within one producer run, and not resumed across a process restart. An incompatible producer is refused when the edge is configured.").default(json!(DeliveryGuarantee::ExactlyOnce)).allowed([json!(DeliveryGuarantee::ExactlyOnce), json!(DeliveryGuarantee::AtLeastOnce)]),
            Field::on_permanent_failure(),
            Field::new("outputs", Object, false, "The derived `inputLabels` setting: DrasiLib fills it from the graph definition's inputs, mapping each input's label (its `as`, or the producer's name) to {component, port}, and refuses a definition that writes it. A host that builds the configuration outside a definition supplies it; an output it leaves out is named after its producing component. The label names the output in routes and the template context.").constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::output_aliases()),
            Field::new("routes", Object, false, "Per-output-alias command templates: {alias: {added?, updated?, deleted?: {template}}}. A route may also name the last dotted segment of an alias.").default(json!({})).try_constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::input_label_keys(json!({}))),
            Field::new("defaultTemplate", Object, false, "Command templates used when no route matches: {added?, updated?, deleted?: {template}}. At least one template must be configured across routes and defaultTemplate."),
            Field::new("commandTimeoutMs", Integer, false, "Deadline for each server round trip of a delivery statement (never for a whole input). An expired command drops the connection.").default(DEFAULT_COMMAND_TIMEOUT_MS).minimum(1).maximum(MAX_COMMAND_TIMEOUT_MS),
            Field::new("connectTimeoutMs", Integer, false, "Deadline for TCP, TLS and login of one connection attempt.").default(DEFAULT_CONNECT_TIMEOUT_MS).minimum(1).maximum(MAX_CONNECT_TIMEOUT_MS),
            Field::new("shutdownTimeoutMs", Integer, false, "Bound on closing the connection at Stop and Dispose when the host gives no earlier deadline.").default(DEFAULT_SHUTDOWN_TIMEOUT_MS).minimum(1).maximum(settings::MAX_DURATION_MS),
        ]
        .into_iter()
        .chain(ClientTls::fields(
            "The default roots are the system roots. Requires encryption; mutually exclusive \
             with trustServerCertificate. SQL Server takes no client certificate.",
            false,
        )),
            |field| {
                matches!(
                    field,
                    "encryption" | "trustServerCertificate" | "hostNameInCertificate"
                )
                .then_some(drasi_plugin_sdk::contracts::ChangeClass::Runtime)
            },
        )
    }

    /// Deserializes and validates everything that does not depend on the
    /// graph's incoming edges, including template compilation.
    pub fn parse(value: Value) -> Result<Self> {
        check_template_shape(&value)?;
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    /// Runs the field checks that need no identity binding information.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting.
    pub fn validate(&self) -> Result<()> {
        self.connection_settings().validate()?;
        drasi_mssql_common::client::validate_literal_credentials(
            &self.user,
            self.password.as_ref().map(SecretString::expose),
            true,
        )?;
        drasi_plugin_sdk::contracts::RefusesSetting::at_setting(
            ProgressTable::parse(&self.progress_table),
            "progressTable",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_MAX_STREAMS).contains(&self.max_streams),
            "maxStreams",
            format!("maxStreams must be in 1..={MAX_MAX_STREAMS}"),
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_COMMAND_TIMEOUT_MS).contains(&self.command_timeout_ms),
            "commandTimeoutMs",
            format!("commandTimeoutMs must be in 1..={MAX_COMMAND_TIMEOUT_MS}"),
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_CONNECT_TIMEOUT_MS).contains(&self.connect_timeout_ms),
            "connectTimeoutMs",
            format!("connectTimeoutMs must be in 1..={MAX_CONNECT_TIMEOUT_MS}"),
        )?;
        settings::validate_duration("shutdownTimeoutMs", self.shutdown_timeout_ms)?;
        drasi_plugin_sdk::contracts::RefusesSetting::at_setting(
            self.outputs.validate(),
            "outputs",
        )?;
        ensure!(
            !Commands::compile(Placeholder::AtP, self.templates())?.is_empty(),
            "configure at least one command template in routes or defaultTemplate"
        );
        Ok(())
    }

    /// Runs the credential checks for construction: literal SQL credentials are
    /// required unless the host binds an activation identity.
    pub fn validate_credentials(&self, identity_bound: bool) -> Result<()> {
        drasi_mssql_common::client::validate_literal_credentials(
            &self.user,
            self.password.as_ref().map(SecretString::expose),
            identity_bound,
        )
    }

    /// Runs the checks that depend on the incoming edges: at most 256 outputs, and
    /// every route must name one (fully or by its last dotted segment).
    pub fn validate_outputs(&self, outputs: &ReactionOutputs) -> Result<()> {
        ensure!(
            outputs.aliases().count() <= 256,
            "the SQL Server reaction accepts at most 256 outputs"
        );
        use drasi_plugin_sdk::contracts::RefusesSetting;
        drasi_mssql_common::storedproc::routing::validate_routes(
            self.routes.keys().map(String::as_str),
            outputs.aliases(),
        )
        .at_setting("routes")
    }

    /// Returns the validated cursor table.
    pub fn progress_table(&self) -> Result<ProgressTable> {
        ProgressTable::parse(&self.progress_table)
    }

    /// Returns `commandTimeoutMs` as a duration.
    pub fn command_timeout(&self) -> Duration {
        Duration::from_millis(self.command_timeout_ms)
    }

    /// Returns `connectTimeoutMs` as a duration.
    pub fn connect_timeout(&self) -> Duration {
        Duration::from_millis(self.connect_timeout_ms)
    }

    /// Returns `shutdownTimeoutMs` as a duration.
    pub fn shutdown_timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms)
    }

    /// Returns every configured template with a description of where it is.
    pub fn templates(&self) -> Vec<(String, &str)> {
        fn add<'a>(
            templates: &mut Vec<(String, &'a str)>,
            config: &'a RouteTemplates,
            location: &str,
        ) {
            for (operation, spec) in [
                ("added", &config.added),
                ("updated", &config.updated),
                ("deleted", &config.deleted),
            ] {
                if let Some(spec) = spec {
                    templates.push((format!("{location}.{operation}"), spec.template.as_str()));
                }
            }
        }
        let mut templates = Vec::new();
        let mut routes: Vec<_> = self.routes.iter().collect();
        routes.sort_by(|left, right| left.0.cmp(right.0));
        for (alias, config) in routes {
            add(&mut templates, config, &format!("routes.{alias}"));
        }
        if let Some(config) = &self.default_template {
            add(&mut templates, config, "defaultTemplate");
        }
        templates
    }

    /// Returns the template for an output alias and operation, by the shared rule:
    /// full alias, then the alias's last dotted segment, then
    /// `defaultTemplate`. The first configured template wins, even an empty
    /// one, which calls nothing.
    pub fn template_for(&self, alias: &str, operation: OperationType) -> Option<&str> {
        drasi_mssql_common::storedproc::routing::select(
            &self.routes,
            self.default_template.as_ref(),
            alias,
            |config| config.spec(operation),
        )
        .map(|spec| spec.template.as_str())
    }

    /// Returns the transport settings, in the shared SQL Server client's terms.
    pub fn connection_settings(&self) -> drasi_mssql_common::client::ConnectionSettings<'_> {
        drasi_mssql_common::client::ConnectionSettings {
            host: &self.host,
            port: self.port,
            database: &self.database,
            encryption: self.encryption,
            trust_server_certificate: self.trust_server_certificate,
            tls_ca_pem: self.tls_ca_pem.as_deref(),
            host_name_in_certificate: self.host_name_in_certificate.as_deref(),
            command_timeout: self.command_timeout(),
            connect_timeout: self.connect_timeout(),
            application_name: "drasi-reaction-storedproc-mssql",
        }
    }
}

/// `routes` and `defaultTemplate` use the shared `RouteTemplates`, which accepts
/// unknown keys. Reject misspelled operations or template fields instead.
fn check_template_shape(value: &Value) -> Result<()> {
    fn operations(config: &Value, location: &str) -> Result<()> {
        let Some(config) = config.as_object() else {
            bail!("{location} must be an object");
        };
        for (operation, spec) in config {
            ensure!(
                matches!(operation.as_str(), "added" | "updated" | "deleted"),
                "{location}: unknown operation {operation}; use added, updated or deleted"
            );
            let Some(spec) = spec.as_object() else {
                bail!("{location}.{operation} must be an object with a template");
            };
            for key in spec.keys() {
                ensure!(
                    key == "template",
                    "{location}.{operation}: unknown field {key}; only template is supported"
                );
            }
        }
        Ok(())
    }
    if let Some(routes) = value.get("routes") {
        let Some(routes) = routes.as_object() else {
            bail!("routes must be an object");
        };
        for (alias, config) in routes {
            operations(config, &format!("routes.{alias}"))?;
        }
    }
    if let Some(config) = value
        .get("defaultTemplate")
        .filter(|value| !value.is_null())
    {
        operations(config, "defaultTemplate")?;
    }
    Ok(())
}
