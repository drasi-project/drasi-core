// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The HTTP bootstrap provider's configuration and its published definition.

use crate::rest::{config::HttpBootstrapSettings, reader::HttpSnapshotReader};
use anyhow::Result;
use drasi_http_common::http_client::{HttpVersion, MAX_REDIRECTS};
use drasi_network_common::client_tls::ClientTls;
use drasi_plugin_sdk::contracts::{ConfigurationRefusal, RefusesSetting, SecretString};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::Instant;

/// Default `maxResponseBytes`.
pub(crate) const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound on `maxResponseBytes`.
pub(crate) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Default `outputCapacity`.
pub(crate) const DEFAULT_OUTPUT_CAPACITY: usize = 64;
/// Upper bound on `outputCapacity`.
pub(crate) const MAX_OUTPUT_CAPACITY: usize = 65_536;
/// Default `maxDurationMs`.
pub(crate) const DEFAULT_MAX_DURATION_MS: u64 = 300_000;
/// Default `shutdownTimeoutMs`.
pub(crate) const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 5_000;

fn response_bytes() -> usize {
    DEFAULT_MAX_RESPONSE_BYTES
}
fn output_capacity() -> usize {
    DEFAULT_OUTPUT_CAPACITY
}
fn duration_ms() -> u64 {
    DEFAULT_MAX_DURATION_MS
}
fn shutdown_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}

/// Returns the published configuration: the fields of [`HttpBootstrapConfig`] with
/// their serde defaults and the bounds `validate` enforces. `settings` is
/// the typed `rest` bootstrap settings object (camelCase at
/// every level; an unknown key at any level is refused when parsed); its
/// endpoints' authentication secrets are secret positions.
pub fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::contracts::ChangeClass;
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    use serde_json::json;
    let auth = Schema::new([
        Field::new(
            "type",
            String,
            true,
            "bearer, apiKey, basic or oauth2ClientCredentials.",
        )
        .allowed(["bearer", "apiKey", "basic", "oauth2ClientCredentials"].map(|kind| json!(kind))),
        Field::new("token", String, false, "Bearer token (bearer).").secret(),
        Field::new(
            "location",
            String,
            false,
            "Where the API key goes (apiKey): header or query.",
        )
        .allowed([json!("header"), json!("query")]),
        Field::new(
            "name",
            String,
            false,
            "Header or query parameter name of the API key (apiKey).",
        ),
        Field::new("value", String, false, "The API key (apiKey).").secret(),
        Field::new("username", String, false, "User name (basic)."),
        Field::new(
            "password",
            String,
            false,
            "Password (basic); empty when absent.",
        )
        .secret(),
        Field::new(
            "tokenUrl",
            String,
            false,
            "Token endpoint (oauth2ClientCredentials).",
        ),
        Field::new(
            "clientId",
            String,
            false,
            "Client ID (oauth2ClientCredentials).",
        ),
        Field::new(
            "clientSecret",
            String,
            false,
            "Client secret (oauth2ClientCredentials).",
        )
        .secret(),
        Field::new(
            "scopes",
            Array,
            false,
            "Scopes requested (oauth2ClientCredentials).",
        ),
    ]);
    let endpoint = Schema::new([
        Field::new("url", String, true, "The http:// or https:// URL to read, without credentials or a fragment."),
        Field::new("method", String, false, "GET, POST or PUT.").allowed([json!("GET"), json!("POST"), json!("PUT")]),
        Field::map("headers", false, "Request headers.", Field::item(String, "One header value.")),
        Field::new("body", Json, false, "JSON request body (POST and PUT)."),
        // Credentials decide access, not what is read.
        Field::object("auth", false, "Authentication of the endpoint's requests.", auth).change(ChangeClass::Runtime),
        Field::new("pagination", Object, false, "Pagination: {type: offsetLimit|pageNumber|cursor|linkHeader|nextUrl, ...} (see the README)."),
        Field::new("response", Object, true, "Response parsing and element mapping: {itemsPath, contentType, mappings} (see the README)."),
    ]);
    // What is read (the endpoints, their requests and mappings, and the
    // labels kept) is `state`. Credentials, bounds, buffering and the
    // transport only build the provider again: `runtime`.
    let runtime = ChangeClass::Runtime;
    let settings = Schema::new([
        Field::array("endpoints", true, "HTTP endpoints to read, in order.", Field::item(Object, "One endpoint.").members(endpoint)),
        Field::new("timeoutMs", Integer, false, "Deadline of one request, in milliseconds.").default(30_000).minimum(1).change(runtime),
        Field::new("maxRetries", Integer, false, "Retries of a failed request.").default(3).minimum(0).maximum(100).change(runtime),
        Field::new("retryDelayMs", Integer, false, "First retry delay ceiling; it doubles per retry, with jitter, up to 60 s, and a 429 or 503 response's Retry-After raises it.").default(1000).minimum(0).change(runtime),
        Field::new("maxPages", Integer, false, "Pages read from one endpoint at most; a snapshot that needs more fails.").default(10_000).minimum(1).change(runtime),
    ]);
    Schema::new(
        [
            Field::object("settings", true, "HTTP endpoints to read. Every key is camelCase at every level; unknown keys are refused.", settings),
            Field::new("nodeLabels", Array, false, "Upper bound on the node labels read; empty reads every label. Each query's labels narrow it further.").default(json!([])),
            Field::new("relationLabels", Array, false, "Upper bound on the relation labels read; empty reads every label.").default(json!([])),
            Field::new("maxResponseBytes", Integer, false, "Largest response body accepted, in bytes.").default(DEFAULT_MAX_RESPONSE_BYTES as u64).minimum(1).maximum(MAX_RESPONSE_BYTES as u64).change(runtime),
            Field::new("outputCapacity", Integer, false, "Elements buffered between the HTTP reader and the query.").default(DEFAULT_OUTPUT_CAPACITY as u64).minimum(1).maximum(MAX_OUTPUT_CAPACITY as u64).change(runtime),
            Field::new("maxDurationMs", Integer, false, "Deadline for the whole snapshot.").default(DEFAULT_MAX_DURATION_MS).minimum(1).change(runtime),
            Field::new("shutdownTimeoutMs", Integer, false, "Bound on waiting for the reader to stop.").default(DEFAULT_SHUTDOWN_TIMEOUT_MS).minimum(1).change(runtime),
            Field::new("maxRedirects", Integer, false, "Redirects followed within the endpoint's origin (scheme, host and port); 0 follows none and fails on a redirect status.").default(0).minimum(0).maximum(u64::from(MAX_REDIRECTS)).change(runtime),
            Field::new("httpVersion", String, false, "http1 (HTTP/1.1 only), http2 (HTTP/2 only: ALPN over TLS, prior knowledge over http://) or auto (HTTP/2 when the server offers it through ALPN).").default(json!(HttpVersion::default())).allowed(HttpVersion::VALUES.map(|version| json!(version))).change(runtime),
        ]
        .into_iter()
        // The shared TLS options carry no change class of their own.
        .chain(
            ClientTls::fields("The default roots are the bundled Mozilla roots.", true)
                .into_iter()
                .map(|field| field.change(runtime)),
        ),
    )
}

/// The provider's configuration. The served source and stream are not
/// configured: the graph relation (the source whose bootstrap input the
/// provider is connected to) supplies them. `nodeLabels`/`relationLabels`
/// are an upper bound on what the provider reads (empty means every label);
/// each query's declared labels narrow it further.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpBootstrapConfig {
    /// The REST endpoints, their requests, pagination and mappings.
    pub settings: HttpBootstrapSettings,
    /// Upper bound on the node labels read; empty reads every label.
    #[serde(default)]
    pub node_labels: Vec<String>,
    /// Upper bound on the relation labels read; empty reads every label.
    #[serde(default)]
    pub relation_labels: Vec<String>,
    /// Largest response body accepted, in bytes.
    #[serde(default = "response_bytes")]
    pub max_response_bytes: usize,
    /// Elements buffered between the HTTP reader and the query.
    #[serde(default = "output_capacity")]
    pub output_capacity: usize,
    /// Deadline for the whole snapshot, in milliseconds.
    #[serde(default = "duration_ms")]
    pub max_duration_ms: u64,
    /// Bound on waiting for the reader to stop, in milliseconds.
    #[serde(default = "shutdown_ms")]
    pub shutdown_timeout_ms: u64,
    /// Redirects followed within the endpoint's origin; 0 follows none and
    /// fails on a redirect status.
    #[serde(default)]
    pub max_redirects: u32,
    /// The HTTP protocol version used.
    #[serde(default)]
    pub http_version: HttpVersion,
    /// Additional CA certificates (PEM) trusted for every endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Private key (PEM) of the client certificate; a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
}

impl HttpBootstrapConfig {
    /// Parses and validates a configuration; unknown keys at any level fail.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type, an invalid value or
    /// invalid TLS material.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        config.validate()?;
        Ok(config)
    }

    /// Returns the client TLS settings of every endpoint.
    pub fn client_tls(&self) -> ClientTls {
        ClientTls {
            ca_pem: self.tls_ca_pem.clone(),
            certificate_pem: self.tls_client_certificate_pem.clone(),
            private_key_pem: self.tls_client_private_key_pem.clone(),
        }
    }

    /// Checks the rules the schema cannot express. Each refusal names its
    /// setting.
    pub(crate) fn validate(&self) -> Result<()> {
        HttpSnapshotReader::validate_settings(&self.settings).within("settings")?;
        self.client_tls().validate()?;
        ConfigurationRefusal::ensure(
            self.max_redirects <= MAX_REDIRECTS,
            "maxRedirects",
            format!("must not exceed {MAX_REDIRECTS}"),
        )?;
        ConfigurationRefusal::ensure(
            (1..=MAX_RESPONSE_BYTES).contains(&self.max_response_bytes),
            "maxResponseBytes",
            format!("must be in 1..={MAX_RESPONSE_BYTES}"),
        )?;
        ConfigurationRefusal::ensure(
            (1..=MAX_OUTPUT_CAPACITY).contains(&self.output_capacity),
            "outputCapacity",
            format!("must be in 1..={MAX_OUTPUT_CAPACITY}"),
        )?;
        ConfigurationRefusal::ensure(
            self.settings.max_retries <= 100,
            "settings.maxRetries",
            "must not exceed 100",
        )?;
        ConfigurationRefusal::ensure(
            self.settings.max_pages.is_none_or(|pages| pages > 0),
            "settings.maxPages",
            "must be positive",
        )?;
        for (name, millis) in [
            ("maxDurationMs", self.max_duration_ms),
            ("shutdownTimeoutMs", self.shutdown_timeout_ms),
            ("settings.timeoutMs", self.settings.timeout_ms),
        ] {
            ConfigurationRefusal::ensure(millis > 0, name, "must be positive")?;
            ConfigurationRefusal::ensure(
                Instant::now()
                    .checked_add(Duration::from_millis(millis))
                    .is_some(),
                name,
                "is not representable",
            )?;
        }
        Ok(())
    }
}
