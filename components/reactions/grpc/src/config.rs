// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration for `drasi.reaction/grpc` and
//! `drasi.reaction/grpc-delivery`.
//!
//! Every field, its default, range, secrecy and update boundary is listed in
//! `CONFIGURATION.md`. [`GrpcReactionConfig::definition`] and
//! [`GrpcDeliveryReactionConfig::definition`] publish the same defaults the
//! constructors apply.

pub mod routing;

use anyhow::{Context, Result};
pub use drasi_network_common::batching::AdaptiveBatchSettings;
use drasi_network_common::batching::BatchLimit;
use drasi_network_common::client_tls::ClientTls;
use drasi_network_common::config::{
    duration, normalized_headers, timeout_ms, SecretString, RESERVED_HEADERS,
};
pub use drasi_plugin_sdk::contracts::PermanentFailurePolicy;
use drasi_plugin_sdk::contracts::RefusesSetting;
use drasi_plugin_sdk::contracts::{OutputAliases, ReactionOutputs};
pub use routing::{GrpcRoute, GrpcRouting, OutputFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Largest fixed or adaptive batch, in changes.
pub const MAX_BATCH_SIZE: usize = drasi_network_common::batching::MAX_BATCH_SIZE;
/// Largest host collection delay, in milliseconds.
pub const MAX_FLUSH_TIMEOUT_MS: u64 = 60_000;
/// Largest host collection byte bound.
pub const MAX_BATCH_BYTES: usize = 64 * 1024 * 1024;
/// Largest encoded request.
pub const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
/// Largest HTTP/2 keepalive interval or timeout, in milliseconds.
pub const MAX_KEEPALIVE_MS: u64 = 3_600_000;
/// The host-batching settings, which `drasi.reaction/grpc-delivery` does not
/// take: its host delivery runner hands it one operation at a time.
pub const BATCHING_FIELDS: [&str; 4] = [
    "maxBatchSize",
    "batchFlushTimeoutMs",
    "adaptive",
    "maxBatchBytes",
];

fn endpoint() -> String {
    "grpc://localhost:50052".into()
}
fn connect_timeout() -> u64 {
    10_000
}
fn keepalive_interval() -> u64 {
    30_000
}
fn keepalive_timeout() -> u64 {
    20_000
}
fn default_max_batch_size() -> usize {
    1
}
fn flush_timeout() -> u64 {
    100
}
fn batch_bytes() -> usize {
    16 * 1024 * 1024
}
fn request_bytes() -> usize {
    4 * 1024 * 1024
}
fn is_false(value: &bool) -> bool {
    !value
}

/// Request compression.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Compression {
    /// Requests are sent uncompressed.
    #[default]
    None,
    /// Requests are gzip-compressed; gzip responses are accepted.
    Gzip,
}

/// Settings for one gRPC graph-change reaction. Each bound output may be a
/// source, a continuous model or a query port.
///
/// Secret fields (`secretMetadata`, `tlsClientPrivateKeyPem`) are supplied as
/// host secret references and never printed by `Debug`. `configuration()`
/// returns them because it is the persistence hook.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GrpcReactionConfig {
    /// Optional aliases for incoming outputs: a map of alias to {component, port?}. Every incoming
    /// graph edge is accepted whether or not it is aliased; the graph supplies the producing
    /// component, output port and stream. An unaliased output is named after its producing
    /// component. The alias names the output in templates.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    /// Receiver address: grpc:// or http:// for plaintext, grpcs:// or https:// for TLS. Host and
    /// optional port only; no path, credentials or query.
    #[serde(default = "endpoint")]
    pub endpoint: String,
    /// Additional CA certificates (PEM) trusted when verifying the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Private key (PEM) of the client certificate; a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
    /// Server name verified against the receiver certificate instead of the endpoint host. Requires
    /// a TLS endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_domain_name: Option<String>,
    /// ASCII gRPC request metadata (name to value), sent as headers and in the request's metadata
    /// map. Names are case-insensitive; x-drasi-component, x-drasi-port and x-drasi-delivery-id are
    /// supplied automatically and may not be set.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    /// Credential metadata (name to value), sent only as request headers and never logged. Names
    /// may not repeat metadata or template metadata names or use reserved names.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_metadata: BTreeMap<String, SecretString>,
    /// Deadline for each ProcessChanges call in milliseconds, propagated to the receiver as grpc-
    /// timeout. Connection setup is bounded separately by connectTimeoutMs.
    #[serde(default = "timeout_ms")]
    pub timeout_ms: u64,
    /// Bound on each connection attempt (TCP, TLS and HTTP/2 setup), in milliseconds.
    #[serde(default = "connect_timeout")]
    pub connect_timeout_ms: u64,
    /// Connect during Start with one attempt bounded by connectTimeoutMs and the Start deadline; a
    /// failed attempt fails Start with a retryable error. When false, Start does not contact the
    /// receiver and the first delivery connects.
    #[serde(default, skip_serializing_if = "is_false")]
    pub require_connected_at_start: bool,
    /// What the graph does with an input the receiver can never accept.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
    /// HTTP/2 PING interval while a call is open, in milliseconds; 0 disables keepalive.
    #[serde(default = "keepalive_interval")]
    pub keep_alive_interval_ms: u64,
    /// Time to wait for a keepalive PING acknowledgement before closing the connection, in
    /// milliseconds.
    #[serde(default = "keepalive_timeout")]
    pub keep_alive_timeout_ms: u64,
    /// Request compression: none or gzip.
    #[serde(default)]
    pub compression: Compression,
    /// Fixed batch item target; may not be combined with adaptive.
    #[serde(default = "default_max_batch_size")]
    pub max_batch_size: usize,
    /// Host collection deadline in fixed mode; sparse batches flush without acknowledging early.
    #[serde(default = "flush_timeout")]
    pub batch_flush_timeout_ms: u64,
    /// The shared adaptive batching object; replaces the fixed
    /// `maxBatchSize`/`batchFlushTimeoutMs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<AdaptiveBatchSettings>,
    /// Per-output-alias and default body and request-metadata templates. Templates replace only the
    /// payload; typed images, identity and operation are never rewritten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_templates: Option<GrpcRouting>,
    /// Host collection byte bound; larger individual inputs use direct handling.
    #[serde(default = "batch_bytes")]
    pub max_batch_bytes: usize,
    /// Maximum encoded protobuf request; compatible changes split before this limit and a larger
    /// single change fails under failurePolicy.
    #[serde(default = "request_bytes")]
    pub max_request_bytes: usize,
    /// canonicalJson includes the canonical JSON payload; proto sends the typed before/after fields
    /// without that payload.
    #[serde(default)]
    pub output_format: OutputFormat,
}

/// The validated destination address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    /// `http://host:port` or `https://host:port`, as tonic expects it.
    pub uri: String,
    /// Whether the endpoint uses TLS (`grpcs://` or `https://`).
    pub tls: bool,
}

impl GrpcReactionConfig {
    /// Returns the published configuration schema.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        drasi_plugin_sdk::config::Schema::new(Self::fields())
    }

    fn fields() -> impl Iterator<Item = drasi_plugin_sdk::config::Field> {
        use drasi_plugin_sdk::contracts::ChangeClass::{Live, Runtime};
        use drasi_plugin_sdk::{config::Field, config::ValueType::*};
        use serde_json::json;
        [
            Field::new("outputs", Object, false, "Optional aliases for incoming outputs: a map of alias to {component, port?}. Every incoming graph edge is accepted whether or not it is aliased; the graph supplies the producing component, output port and stream. An unaliased output is named after its producing component. The alias names the output in templates.").constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::output_aliases()),
            Field::new("endpoint", String, false, "Receiver address: grpc:// or http:// for plaintext, grpcs:// or https:// for TLS. Host and optional port only; no path, credentials or query.").default(endpoint()).change(Runtime),
            Field::new("tlsDomainName", String, false, "Server name verified against the receiver certificate instead of the endpoint host. Requires a TLS endpoint.").change(Runtime),
            Field::new("metadata", Object, false, "ASCII gRPC request metadata (name to value), sent as headers and in the request's metadata map. Names are case-insensitive; x-drasi-component, x-drasi-port and x-drasi-delivery-id are supplied automatically and may not be set.").default(json!({})).change(Live),
            Field::map("secretMetadata", false, "Credential metadata (name to value), sent only as request headers and never logged. Names may not repeat metadata or template metadata names or use reserved names.", Field::item(String, "One metadata value; a secret reference.").secret()).change(Live),
            Field::new("timeoutMs", Integer, false, "Deadline for each ProcessChanges call in milliseconds, propagated to the receiver as grpc-timeout. Connection setup is bounded separately by connectTimeoutMs.").default(timeout_ms()).minimum(1).change(Live),
            Field::new("connectTimeoutMs", Integer, false, "Bound on each connection attempt (TCP, TLS and HTTP/2 setup), in milliseconds.").default(connect_timeout()).minimum(1).change(Runtime),
            Field::new("requireConnectedAtStart", Boolean, false, "Connect during Start with one attempt bounded by connectTimeoutMs and the Start deadline; a failed attempt fails Start with a retryable error. When false, Start does not contact the receiver and the first delivery connects.").default(false).change(Live),
            Field::on_permanent_failure(),
            Field::new("keepAliveIntervalMs", Integer, false, "HTTP/2 PING interval while a call is open, in milliseconds; 0 disables keepalive.").default(keepalive_interval()).minimum(0).maximum(MAX_KEEPALIVE_MS).change(Runtime),
            Field::new("keepAliveTimeoutMs", Integer, false, "Time to wait for a keepalive PING acknowledgement before closing the connection, in milliseconds.").default(keepalive_timeout()).minimum(1).maximum(MAX_KEEPALIVE_MS).change(Runtime),
            Field::new("compression", String, false, "Request compression: none or gzip.").default(json!(Compression::default())).allowed([json!(Compression::None), json!(Compression::Gzip)]).change(Runtime),
            Field::new("maxBatchSize", Integer, false, "Most changes in one request in fixed mode; may not be combined with adaptive.").default(default_max_batch_size()).minimum(1).maximum(MAX_BATCH_SIZE as u64).change(Live),
            Field::new("batchFlushTimeoutMs", Integer, false, "Host collection deadline in fixed mode; sparse batches flush without acknowledging early.").default(flush_timeout()).minimum(1).maximum(MAX_FLUSH_TIMEOUT_MS).change(Live),
            Field::new("adaptive", Object, false, &AdaptiveBatchSettings::field_description("Adaptive host batching; mutually exclusive with maxBatchSize/batchFlushTimeoutMs.", "65536")).change(Live),
            Field::new("outputTemplates", Object, false, "Per-output-alias and default body and request-metadata templates. Templates replace only the payload; typed images, identity and operation are never rewritten.").try_constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::try_new(serde_json::json!({"type": "object", "properties": {"routes": {"type": "object", drasi_plugin_sdk::contracts::definition::KEYS_KEYWORD: "inputLabels"}}}))).change(Live),
            Field::new("maxBatchBytes", Integer, false, "Host collection byte bound; larger individual inputs use direct handling.").default(batch_bytes()).minimum(1).maximum(MAX_BATCH_BYTES as u64).change(Live),
            Field::new("maxRequestBytes", Integer, false, "Maximum encoded protobuf request; compatible changes split before this limit and a larger single change fails under failurePolicy.").default(request_bytes()).minimum(1).maximum(MAX_REQUEST_BYTES as u64).change(Runtime),
            Field::new("outputFormat", String, false, "canonicalJson includes the canonical JSON payload; proto sends the typed before/after fields without that payload.").default(json!(OutputFormat::default())).allowed([json!(OutputFormat::CanonicalJson), json!(OutputFormat::Proto)]).change(Live),
        ]
        .into_iter()
        .chain(
            ClientTls::fields(
                "The default roots are the bundled Mozilla roots. Requires an https:// or \
                 grpcs:// endpoint.",
                true,
            )
            .into_iter()
            .map(|field| field.change(Runtime)),
        )
    }

    /// Returns the exposed configuration. With an `adaptive` object the fixed
    /// `maxBatchSize`/`batchFlushTimeoutMs` fields are omitted, so the value can
    /// be parsed again.
    pub fn to_value(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)?;
        if self.adaptive.is_some() {
            if let Some(object) = value.as_object_mut() {
                object.remove("maxBatchSize");
                object.remove("batchFlushTimeoutMs");
            }
        }
        Ok(value)
    }

    /// Parses and validates a configuration object.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or a value that
    /// [`Self::validate`] refuses.
    pub fn parse(value: Value) -> Result<Self> {
        drasi_network_common::config::validate_output_templates(&value, &["metadata"])?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            value.get("adaptive").is_none()
                || (value.get("maxBatchSize").is_none()
                    && value.get("batchFlushTimeoutMs").is_none()),
            "adaptive",
            "adaptive cannot be combined with maxBatchSize or batchFlushTimeoutMs",
        )?;
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    /// Checks the ranges and combinations the published schema cannot express.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting.
    pub fn validate(&self) -> Result<()> {
        self.outputs.validate().at_setting("outputs")?;
        let destination = self.destination()?;
        tonic::transport::Endpoint::from_shared(destination.uri.clone())
            .context("invalid endpoint")
            .at_setting("endpoint")?;
        let tls = self.client_tls();
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            destination.tls || (!tls.is_configured() && self.tls_domain_name.is_none()),
            "endpoint",
            "TLS settings require an https:// or grpcs:// endpoint",
        )?;
        tls.validate()?;
        if let Some(domain) = &self.tls_domain_name {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                !domain.is_empty()
                    && domain.len() <= 253
                    && domain
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':')),
                "tlsDomainName",
                "tlsDomainName must be a DNS name or IP address",
            )?;
        }
        duration(self.timeout_ms, "timeoutMs")?;
        duration(self.connect_timeout_ms, "connectTimeoutMs")?;
        duration(self.batch_flush_timeout_ms, "batchFlushTimeoutMs")?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.keep_alive_interval_ms <= MAX_KEEPALIVE_MS,
            "keepAliveIntervalMs",
            "keepalive settings exceed supported bounds",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_KEEPALIVE_MS).contains(&self.keep_alive_timeout_ms),
            "keepAliveTimeoutMs",
            "keepalive settings exceed supported bounds",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_BATCH_SIZE).contains(&self.max_batch_size),
            "maxBatchSize",
            "invalid fixed batching bounds",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.batch_flush_timeout_ms <= MAX_FLUSH_TIMEOUT_MS,
            "batchFlushTimeoutMs",
            "invalid fixed batching bounds",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_BATCH_BYTES).contains(&self.max_batch_bytes),
            "maxBatchBytes",
            "invalid maxBatchBytes",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_REQUEST_BYTES).contains(&self.max_request_bytes),
            "maxRequestBytes",
            "invalid maxRequestBytes",
        )?;
        let metadata = self.normalized_metadata()?;
        let secret = self.secret_headers()?;
        let template_names = self.template_metadata_names()?;
        for name in secret.keys() {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                !metadata.contains_key(name) && !template_names.contains(name),
                "secretMetadata",
                format!("secretMetadata name {name} repeats a metadata or template metadata name"),
            )?;
        }
        crate::render::Renderer::new(self.output_templates.as_ref())?;
        if let Some(adaptive) = &self.adaptive {
            adaptive.validate(BatchLimit::REACTION)?;
        }
        Ok(())
    }

    /// Checks that depend on the incoming edges: template routes must name an
    /// output of this reaction (its full alias or the alias's last dotted segment).
    pub fn validate_outputs(&self, outputs: &ReactionOutputs) -> Result<()> {
        let routes = self
            .output_templates
            .iter()
            .flat_map(|templates| templates.routes.keys().map(String::as_str));
        drasi_template_common::routing::validate_routes(routes, outputs.aliases())?;
        Ok(())
    }

    /// Returns the scheme-mapped receiver address.
    pub fn destination(&self) -> Result<Destination> {
        let (scheme, rest) = self
            .endpoint
            .split_once("://")
            .context("endpoint must include a scheme")
            .at_setting("endpoint")?;
        let tls = match scheme.to_ascii_lowercase().as_str() {
            "grpc" | "http" => false,
            "grpcs" | "https" => true,
            other => {
                return Err(drasi_plugin_sdk::contracts::ConfigurationRefusal::at(
                    "endpoint",
                    format!("unsupported endpoint scheme {other}; use grpc, http, grpcs or https"),
                )
                .into())
            }
        };
        let uri = format!("{}://{rest}", if tls { "https" } else { "http" });
        let url = reqwest::Url::parse(&uri)
            .context("invalid endpoint")
            .at_setting("endpoint")?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            url.host_str().is_some()
                && url.path() == "/"
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "endpoint",
            "endpoint must name only a host and optional port",
        )?;
        Ok(Destination { uri, tls })
    }

    /// Returns the client TLS settings.
    pub fn client_tls(&self) -> ClientTls {
        ClientTls {
            ca_pem: self.tls_ca_pem.clone(),
            certificate_pem: self.tls_client_certificate_pem.clone(),
            private_key_pem: self.tls_client_private_key_pem.clone(),
        }
    }

    /// Returns the configured metadata with lowercase names, validated as gRPC
    /// ASCII metadata and free of reserved names.
    pub fn normalized_metadata(&self) -> Result<BTreeMap<String, String>> {
        let metadata = normalized_headers(&self.metadata, "metadata")?;
        for (name, value) in &metadata {
            ascii_metadata(name, value)
                .with_context(|| format!("invalid metadata entry {name}"))
                .at_setting("metadata")?;
        }
        Ok(metadata)
    }

    /// Returns the secret metadata with lowercase names. Errors never contain
    /// values.
    pub fn secret_headers(&self) -> Result<BTreeMap<String, SecretString>> {
        let mut result = BTreeMap::new();
        for (name, value) in &self.secret_metadata {
            let lower = name.to_ascii_lowercase();
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                !RESERVED_HEADERS.contains(&lower.as_str()),
                "secretMetadata",
                format!("{lower} is supplied automatically and may not be configured"),
            )?;
            // The parse errors name neither the name nor the value.
            ascii_metadata(&lower, value.expose())
                .with_context(|| {
                    format!("secretMetadata entry {lower} is not valid ASCII gRPC metadata")
                })
                .at_setting("secretMetadata")?;
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                result.insert(lower, value.clone()).is_none(),
                "secretMetadata",
                "duplicate secretMetadata name ignoring case",
            )?;
        }
        Ok(result)
    }

    /// Returns the lowercase names of every template-rendered metadata entry, validated
    /// as gRPC metadata names and free of reserved names.
    fn template_metadata_names(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut names = std::collections::BTreeSet::new();
        let Some(templates) = &self.output_templates else {
            return Ok(names);
        };
        for query in templates
            .default_template
            .iter()
            .chain(templates.routes.values())
        {
            for spec in [&query.added, &query.updated, &query.deleted]
                .into_iter()
                .flatten()
            {
                for name in spec.extension.metadata.keys() {
                    let lower = name.to_ascii_lowercase();
                    let _: tonic::metadata::MetadataKey<tonic::metadata::Ascii> = lower
                        .parse()
                        .with_context(|| format!("invalid template metadata name {name}"))
                        .at_setting("outputTemplates")?;
                    drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                        !RESERVED_HEADERS.contains(&lower.as_str()),
                        "outputTemplates",
                        format!("{lower} is supplied automatically and may not be templated"),
                    )?;
                    names.insert(lower);
                }
            }
        }
        Ok(names)
    }
}

/// Settings of `drasi.reaction/grpc-delivery`: every setting of
/// [`GrpcReactionConfig`] except the host-batching ones
/// ([`BATCHING_FIELDS`]). Each request carries one change.
#[derive(Clone, Debug, PartialEq)]
pub struct GrpcDeliveryReactionConfig(GrpcReactionConfig);

impl GrpcDeliveryReactionConfig {
    /// Returns the published configuration schema.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        drasi_plugin_sdk::config::Schema::new(
            GrpcReactionConfig::fields().filter(|field| !BATCHING_FIELDS.contains(&field.name())),
        )
    }

    /// Parses and validates a configuration object.
    ///
    /// # Errors
    ///
    /// Returns an error for a host-batching setting, an unknown key, a wrong
    /// type or a value that [`GrpcReactionConfig::validate`] refuses.
    pub fn parse(value: Value) -> Result<Self> {
        if let Some(field) = BATCHING_FIELDS
            .iter()
            .find(|field| value.get(**field).is_some())
        {
            return Err(drasi_plugin_sdk::contracts::ConfigurationRefusal::at(
                *field,
                format!(
                    "unknown field `{field}`: drasi.reaction/grpc-delivery sends one change per request"
                ),
            )
            .into());
        }
        Ok(Self(GrpcReactionConfig::parse(value)?))
    }

    /// Returns the exposed configuration, without host-batching settings.
    pub fn to_value(&self) -> Result<Value> {
        let mut value = self.0.to_value()?;
        if let Some(object) = value.as_object_mut() {
            for field in BATCHING_FIELDS {
                object.remove(field);
            }
        }
        Ok(value)
    }

    /// Returns the settings shared with the gRPC reaction, with the
    /// host-batching settings at their defaults (no batching).
    pub fn settings(&self) -> &GrpcReactionConfig {
        &self.0
    }
}

/// Checks one gRPC ASCII metadata entry. Binary (`-bin`) names are rejected.
pub fn ascii_metadata(name: &str, value: &str) -> Result<()> {
    let _: tonic::metadata::MetadataKey<tonic::metadata::Ascii> = name.parse()?;
    let _: tonic::metadata::MetadataValue<tonic::metadata::Ascii> = value.parse()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const COMPONENT_ID: &str = "63d14bfc-2827-577e-aed6-d4e1f755df25";

    fn outputs() -> Value {
        json!({"q": {"component": COMPONENT_ID, "port": "out"}})
    }

    fn with(extra: Value) -> Value {
        let mut value = json!({"outputs": outputs()});
        if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            value.extend(extra.clone());
        }
        value
    }

    #[test]
    fn stale_producer_keys_and_implicit_ports_are_rejected() {
        for stale in [
            json!({"producer": COMPONENT_ID}),
            json!({"producers": {"q": format!("{COMPONENT_ID}/out")}}),
            json!({"outputs": {"q": {"component": COMPONENT_ID, "stream": "q/out"}}}),
            json!({"outputs": {"bad id": {"component": COMPONENT_ID}}}),
        ] {
            assert!(GrpcReactionConfig::parse(stale.clone()).is_err(), "{stale}");
        }
    }

    #[test]
    fn defaults_serialize_explicitly() -> Result<()> {
        let config = GrpcReactionConfig::parse(with(json!({})))?;
        assert!(GrpcReactionConfig::parse(json!({}))?.outputs.is_empty());
        assert_eq!(
            config.destination()?,
            Destination {
                uri: "http://localhost:50052".into(),
                tls: false
            }
        );
        assert_eq!(
            serde_json::to_value(config)?,
            json!({
                "outputs": outputs(), "endpoint":"grpc://localhost:50052",
                "metadata":{}, "timeoutMs":60000, "connectTimeoutMs":10000,
                "onPermanentFailure":"stall",
                "keepAliveIntervalMs":30000, "keepAliveTimeoutMs":20000,
                "compression":"none", "maxBatchSize":1, "batchFlushTimeoutMs":100,
                "outputFormat":"canonicalJson", "maxBatchBytes":16777216,
                "maxRequestBytes":4194304
            })
        );
        Ok(())
    }

    #[test]
    fn endpoint_schemes_map_to_plaintext_or_tls() -> Result<()> {
        for (endpoint, uri, tls) in [
            ("grpc://h:1", "http://h:1", false),
            ("http://h:1", "http://h:1", false),
            ("grpcs://h:1", "https://h:1", true),
            ("https://h", "https://h", true),
        ] {
            let config = GrpcReactionConfig::parse(with(json!({ "endpoint": endpoint })))?;
            assert_eq!(
                config.destination()?,
                Destination {
                    uri: uri.into(),
                    tls
                }
            );
        }
        Ok(())
    }

    #[test]
    fn templates_are_checked_by_the_shared_engine_at_configuration() {
        for (template, reason) in [
            ("{{", "invalid Handlebars template"),
            ("{{#if}}", "invalid Handlebars template"),
            ("{{lowercase after.id}}", "unsupported template construct"),
        ] {
            for templates in [
                json!({"defaultTemplate": {"added": {"template": template}}}),
                json!({"routes": {"q": {"added": {"template": "{}", "metadata": {"x-id": template}}}}}),
            ] {
                let error =
                    GrpcReactionConfig::parse(with(json!({ "outputTemplates": templates })))
                        .expect_err(template);
                assert!(
                    format!("{error:#}").contains(reason),
                    "{template}: {error:#}"
                );
            }
        }
    }

    #[test]
    fn secrets_are_redacted_from_debug() -> Result<()> {
        let config = GrpcReactionConfig::parse(with(json!({
            "secretMetadata": {"authorization": "Bearer very-secret-value"}
        })))?;
        assert!(!format!("{config:?}").contains("very-secret-value"));
        assert_eq!(
            config.secret_headers()?["authorization"].expose(),
            "Bearer very-secret-value"
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_reserved_and_removed_settings() {
        for field in [
            json!({"metadata":{"x-drasi-component":"other"}}),
            json!({"metadata":{"x-drasi-port":"other"}}),
            json!({"metadata":{"X-Drasi-Delivery-Id":"other"}}),
            json!({"metadata":{"x-custom":"line\nbreak"}}),
            json!({"metadata":{"custom-bin":"text"}}),
            json!({"metadata":{"a":"1","A":"2"}}),
            json!({"secretMetadata":{"x-drasi-delivery-id":"x"}}),
            json!({"secretMetadata":{"authorization":"line\nbreak"}}),
            json!({"metadata":{"authorization":"a"},"secretMetadata":{"Authorization":"b"}}),
            json!({"secretMetadata":{"x-route":"b"},"outputTemplates":{"defaultTemplate":{"added":{"template":"","metadata":{"x-route":"{{sequence}}"}}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"template":"","metadata":{"x-drasi-port":"{{sequence}}"}}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"template":"","metadata":{"bad name":"v"}}}}}),
            json!({"endpoint":"ftp://localhost:50052"}),
            json!({"endpoint":"grpc://localhost:50052/path"}),
            json!({"endpoint":"grpc://user:pw@localhost:50052"}),
            json!({"endpoint":"localhost:50052"}),
            json!({"tlsCaPem":"-----BEGIN CERTIFICATE-----"}),
            json!({"tlsDomainName":"localhost"}),
            json!({"endpoint":"https://h","tlsCaPem":"not pem"}),
            json!({"endpoint":"https://h","tlsClientCertificatePem":"x"}),
            json!({"endpoint":"https://h","tlsDomainName":"bad name"}),
            json!({"maxBatchSize":0}),
            json!({"timeoutMs":0}),
            json!({"connectTimeoutMs":0}),
            // The graph owns retries; the reaction makes one attempt per request.
            json!({"retryBudgetMs":120000}),
            json!({"maxRetries":5}),
            json!({"batchSize":2}),
            json!({"keepAliveTimeoutMs":0}),
            json!({"keepaliveIntervalMs":30000}),
            json!({"compression":"zstd"}),
            json!({"connectionRetryAttempts":1}),
            json!({"initialConnectionTimeoutMs":1}),
            json!({"unknown":true}),
            json!({"adaptive":{},"maxBatchSize":2}),
            json!({"batching":{"mode":"fixed"}}),
            json!({"adaptive":{"adaptiveMaxBatchSize":2}}),
            json!({"adaptive":{"maxBatchSize":65537}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"templat":"bad"}}}}),
            json!({"outputTemplates":{"routes":{"q":{"added":{"url":"not-a-grpc-option"}}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"template":"{{#if}}"}}}}),
        ] {
            let value = with(field);
            assert!(GrpcReactionConfig::parse(value.clone()).is_err(), "{value}");
        }
    }
}
