// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration of the HTTP reaction (`drasi.reaction/http`): fields,
//! published defaults and every check that does not need the graph's edges.

use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::RefusesSetting;
pub mod routing;

pub use drasi_network_common::batching::AdaptiveBatchSettings;
pub use drasi_network_common::config::{duration, SecretString};
use drasi_network_common::{
    client_tls::ClientTls,
    config::{normalized_headers, timeout_ms, RESERVED_HEADERS},
};
pub use drasi_plugin_sdk::contracts::PermanentFailurePolicy;
use drasi_plugin_sdk::contracts::{OutputAliases, ReactionOutputs};
pub use routing::HttpRouting;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Default host collection byte bound for one batch.
pub const DEFAULT_MAX_BATCH_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound on `maxBatchBytes`.
pub const MAX_BATCH_BYTES: usize = 64 * 1024 * 1024;
/// Default and upper bound on one rendered request body.
pub const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
/// Default TCP and TLS connection deadline, in milliseconds.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
/// Default milliseconds after which an idle pooled connection is closed.
pub const DEFAULT_POOL_IDLE_TIMEOUT_MS: u64 = 90_000;
/// Default number of idle pooled connections kept per host.
pub const DEFAULT_POOL_MAX_IDLE_PER_HOST: usize = 10;
/// Upper bound on `poolMaxIdlePerHost`.
pub const MAX_POOL_IDLE_PER_HOST: usize = 1024;
/// Responses that complete a delivery unless configured otherwise. `202
/// Accepted` is excluded: it only says the request was queued.
pub const DEFAULT_SUCCESS_STATUS_CODES: [u16; 4] = [200, 201, 203, 204];

fn batch_bytes() -> usize {
    DEFAULT_MAX_BATCH_BYTES
}
fn request_bytes() -> usize {
    MAX_REQUEST_BYTES
}
fn connect_timeout_ms() -> u64 {
    DEFAULT_CONNECT_TIMEOUT_MS
}
fn pool_idle_timeout_ms() -> u64 {
    DEFAULT_POOL_IDLE_TIMEOUT_MS
}
fn pool_max_idle_per_host() -> usize {
    DEFAULT_POOL_MAX_IDLE_PER_HOST
}
fn success_status_codes() -> Vec<u16> {
    DEFAULT_SUCCESS_STATUS_CODES.to_vec()
}

/// Handling of a change whose operation matches no template route.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnroutedChanges {
    /// Post the change notification to the default destination.
    #[default]
    Send,
    /// Complete the change without a request.
    Ignore,
}

impl UnroutedChanges {
    fn is_send(&self) -> bool {
        *self == Self::Send
    }
}

/// Settings of the HTTP graph-change reaction. Each bound output may be a
/// source, a continuous model or a query port. Secret values never print through
/// `Debug`; serialization returns them because `configuration()` is the
/// persistence hook.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpReactionConfig {
    /// The derived `inputLabels` setting, which DrasiLib fills from the graph
    /// definition's input labels; an author never writes it. Maps each label
    /// to the output it names, `{component, port}`.
    #[serde(default, skip_serializing_if = "OutputAliases::is_empty")]
    pub outputs: OutputAliases,
    /// Fixed default destination (absolute http/https URL). Supply url, baseUrl or both.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Base URL for the default /changes/{alias} destination, template URLs and batchEndpoint.
    /// Defaults to the origin of url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Bearer token sent as `Authorization: Bearer <token>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<SecretString>,
    /// Static request headers. Names are case-insensitive; x-drasi-component, x-drasi-port and
    /// x-drasi-delivery-id are supplied by the reaction and may not be set. content-type defaults
    /// to application/json.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Secret static request headers (for example API keys), merged into headers. The same naming
    /// rules apply and a name may not also appear in headers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_headers: BTreeMap<String, SecretString>,
    /// Per-output-alias (routes) and default (defaultTemplate) Handlebars templates for each
    /// operation (added, updated, deleted): body template, url, method and headers. Template
    /// headers may not name the reaction's reserved headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_templates: Option<HttpRouting>,
    /// The shared adaptive batching object; requires `batchEndpoint`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<AdaptiveBatchSettings>,
    /// Path relative to the base URL for POST {"batch":[...]} delivery; requires adaptive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_endpoint: Option<String>,
    /// Host collection byte bound for one batch of inputs.
    #[serde(default = "batch_bytes")]
    pub max_batch_bytes: usize,
    /// Maximum rendered request body; adaptive batches split at this boundary.
    #[serde(default = "request_bytes")]
    pub max_request_bytes: usize,
    /// Deadline for one HTTP attempt, from connecting until the response body is read.
    #[serde(default = "timeout_ms")]
    pub timeout_ms: u64,
    /// Deadline for establishing a TCP and TLS connection.
    #[serde(default = "connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    /// Idle pooled connections are closed after this many milliseconds.
    #[serde(default = "pool_idle_timeout_ms")]
    pub pool_idle_timeout_ms: u64,
    /// Idle pooled connections kept per host; 0 disables connection reuse.
    #[serde(default = "pool_max_idle_per_host")]
    pub pool_max_idle_per_host: usize,
    /// What the graph does with an input the destination can never accept.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
    /// Response statuses (200..=299) that complete a delivery. 202 is excluded by default because
    /// it only reports queuing.
    #[serde(default = "success_status_codes")]
    pub success_status_codes: Vec<u16>,
    /// What happens to a change whose operation has no template route (neither its alias's route
    /// nor defaultTemplate): send posts the change notification to the default destination; ignore
    /// completes it without a request, so a route that lists only added delivers nothing for
    /// updates and deletes.
    #[serde(default, skip_serializing_if = "UnroutedChanges::is_send")]
    pub unrouted_changes: UnroutedChanges,
    /// Additional CA certificates (PEM) trusted when verifying the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Private key (PEM) of the client certificate; a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
}

impl HttpReactionConfig {
    /// Returns the field descriptions, defaults and ranges published to hosts.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        use drasi_plugin_sdk::contracts::ChangeClass::{Live, Runtime};
        use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
        use serde_json::json;
        // Constant declarations; `metadata_is_valid` proves they are accepted.
        Schema::new([
            Field::new("outputs", Object, false, "The derived `inputLabels` setting: DrasiLib fills it from the graph definition's inputs, mapping each input's label (its `as`, or the producer's name) to {component, port}, and refuses a definition that writes it. A host that builds the configuration outside a definition supplies it; an output it leaves out is named after its producing component. The label names the output in default URLs, template routes and the template context.").constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::output_aliases()),
            Field::new("url", String, false, "Fixed default destination (absolute http/https URL). Supply url, baseUrl or both.").default_description("None; url or baseUrl is required.").change(Runtime),
            Field::new("baseUrl", String, false, "Base URL for the default /changes/{alias} destination, template URLs and batchEndpoint. Defaults to the origin of url.").default_description("The origin of url.").change(Runtime),
            Field::new("token", String, false, "Bearer token sent as Authorization: Bearer <token>.").secret().change(Live),
            Field::new("headers", Object, false, "Static request headers. Names are case-insensitive; x-drasi-component, x-drasi-port and x-drasi-delivery-id are supplied by the reaction and may not be set. content-type defaults to application/json.").default(json!({})).change(Live),
            Field::map("secretHeaders", false, "Secret static request headers (for example API keys), merged into headers. The same naming rules apply and a name may not also appear in headers.", Field::item(String, "One header value; a secret reference.").secret()).change(Live),
            Field::new("outputTemplates", Object, false, "Per-output-alias (routes) and default (defaultTemplate) Handlebars templates for each operation (added, updated, deleted): body template, url, method and headers. Template headers may not name the reaction's reserved headers.").try_constraint(drasi_plugin_sdk::contracts::ConfigurationConstraint::try_new(serde_json::json!({"type": "object", "properties": {"routes": {"type": "object", drasi_plugin_sdk::contracts::definition::KEYS_KEYWORD: "inputLabels"}}}))).change(Live),
            Field::new("adaptive", Object, false, &AdaptiveBatchSettings::field_description("Adaptive host batching; requires batchEndpoint. The host retains inputs until delivery completes.", "65536")).change(Live),
            Field::new("batchEndpoint", String, false, "Path relative to the base URL for POST {\"batch\":[...]} delivery; requires adaptive.").change(Runtime),
            Field::new("maxBatchBytes", Integer, false, "Host collection byte bound for one batch of inputs.").default(batch_bytes()).minimum(1).maximum(MAX_BATCH_BYTES as u64).change(Live),
            Field::new("maxRequestBytes", Integer, false, "Maximum rendered request body; adaptive batches split at this boundary.").default(request_bytes()).minimum(1).maximum(MAX_REQUEST_BYTES as u64).change(Live),
            Field::new("timeoutMs", Integer, false, "Deadline for one HTTP attempt, from connecting until the response body is read.").default(timeout_ms()).minimum(1).change(Live),
            Field::new("connectTimeoutMs", Integer, false, "Deadline for establishing a TCP and TLS connection.").default(connect_timeout_ms()).minimum(1).change(Runtime),
            Field::new("poolIdleTimeoutMs", Integer, false, "Idle pooled connections are closed after this many milliseconds.").default(pool_idle_timeout_ms()).minimum(1).change(Runtime),
            Field::new("poolMaxIdlePerHost", Integer, false, "Idle pooled connections kept per host; 0 disables connection reuse.").default(pool_max_idle_per_host()).minimum(0).maximum(MAX_POOL_IDLE_PER_HOST as u64).change(Runtime),
            Field::on_permanent_failure(),
            Field::new("successStatusCodes", Array, false, "Response statuses (200..=299) that complete a delivery. 202 is excluded by default because it only reports queuing.").default(json!(DEFAULT_SUCCESS_STATUS_CODES)).change(Live),
            Field::new("unroutedChanges", String, false, "What happens to a change whose operation has no template route (neither its alias's route nor defaultTemplate): send posts the change notification to the default destination; ignore completes it without a request, so a route that lists only added delivers nothing for updates and deletes.").default(json!(UnroutedChanges::default())).allowed([json!(UnroutedChanges::Send), json!(UnroutedChanges::Ignore)]).change(Live),
        ]
        .into_iter()
        .chain(
            ClientTls::fields("The default roots are the bundled Mozilla roots.", true)
                .into_iter()
                .map(|field| field.change(Runtime)),
        ))
    }

    /// Deserializes and validates everything that does not depend on the
    /// graph's incoming edges, including template compilation.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type, an invalid value or
    /// a template that does not compile.
    pub fn parse(value: Value) -> Result<Self> {
        drasi_network_common::config::validate_output_templates(
            &value,
            &["url", "method", "headers"],
        )?;
        let mut config: Self = serde_json::from_value(value)?;
        config.validate()?;
        config.headers = normalized_headers(&config.headers, "headers")?;
        let secret_names: BTreeMap<String, String> = config
            .secret_headers
            .iter()
            .map(|(name, value)| (name.clone(), value.expose().to_owned()))
            .collect();
        let normalized = normalized_headers(&secret_names, "secretHeaders")?
            .into_iter()
            .map(|(name, value)| (name, SecretString::new(value)))
            .collect::<BTreeMap<_, _>>();
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            normalized.len() == config.secret_headers.len(),
            "secretHeaders",
            "secretHeaders: duplicate header name ignoring case",
        )?;
        config.secret_headers = normalized;
        for name in config.secret_headers.keys() {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                !config.headers.contains_key(name),
                "secretHeaders",
                format!("header {name} is configured in both headers and secretHeaders"),
            )?;
        }
        if let Some(token) = &config.token {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                !config.headers.contains_key("authorization")
                    && !config.secret_headers.contains_key("authorization"),
                "token",
                "token supplies the authorization header; do not also configure it",
            )?;
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                !token.expose().is_empty()
                    && reqwest::header::HeaderValue::from_str(&format!(
                        "Bearer {}",
                        token.expose()
                    ))
                    .is_ok(),
                "token",
                "token must be a nonempty valid header value",
            )?;
        }
        crate::render::Renderer::new(config.output_templates.as_ref())?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        self.outputs.validate().at_setting("outputs")?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.url.is_empty() || self.base_url.is_some(),
            "url",
            "supply url or baseUrl",
        )?;
        if let Some(base) = &self.base_url {
            check_url(base, "baseUrl")?;
        }
        if !self.url.is_empty() {
            check_url(&self.url, "url")?;
        }
        duration(self.timeout_ms, "timeoutMs")?;
        duration(self.connect_timeout_ms, "connectTimeoutMs")?;
        duration(self.pool_idle_timeout_ms, "poolIdleTimeoutMs")?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.pool_max_idle_per_host <= MAX_POOL_IDLE_PER_HOST,
            "poolMaxIdlePerHost",
            format!("poolMaxIdlePerHost must not exceed {MAX_POOL_IDLE_PER_HOST}"),
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_BATCH_BYTES).contains(&self.max_batch_bytes),
            "maxBatchBytes",
            format!("maxBatchBytes must be in 1..={MAX_BATCH_BYTES}"),
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_REQUEST_BYTES).contains(&self.max_request_bytes),
            "maxRequestBytes",
            format!("maxRequestBytes must be in 1..={MAX_REQUEST_BYTES}"),
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.success_status_codes.is_empty(),
            "successStatusCodes",
            "successStatusCodes must not be empty",
        )?;
        let mut seen = std::collections::BTreeSet::new();
        for status in &self.success_status_codes {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                (200..=299).contains(status),
                "successStatusCodes",
                "successStatusCodes may contain only 2xx statuses",
            )?;
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                seen.insert(*status),
                "successStatusCodes",
                "duplicate successStatusCodes entry",
            )?;
        }
        let base_url = self.base_url()?;
        routing::validate_base_url(&base_url)
            .context("baseUrl")
            .at_setting("baseUrl")?;
        if let Some(templates) = &self.output_templates {
            templates.validate().at_setting("outputTemplates")?;
        }
        if !self.url.is_empty() {
            routing::resolve_http_url(&base_url, &self.url)
                .context("url")
                .at_setting("url")?;
        }
        self.validate_batching()?;
        self.validate_template_destinations(&base_url)?;
        self.client_tls().validate()?;
        Ok(())
    }

    /// `adaptive` and `batchEndpoint` come together; the adaptive object
    /// passes the shared validator with the host's batch bound.
    fn validate_batching(&self) -> Result<()> {
        match (&self.adaptive, &self.batch_endpoint) {
            (None, Some(_)) => Err(drasi_plugin_sdk::contracts::ConfigurationRefusal::at(
                "batchEndpoint",
                "batchEndpoint requires adaptive",
            )
            .into()),
            (Some(_), None) => Err(drasi_plugin_sdk::contracts::ConfigurationRefusal::at(
                "adaptive",
                "adaptive requires batchEndpoint",
            )
            .into()),
            (None, None) => Ok(()),
            (Some(adaptive), Some(endpoint)) => {
                routing::validate_batch_endpoint(endpoint)
                    .context("batchEndpoint")
                    .at_setting("batchEndpoint")?;
                adaptive
                    .validate(drasi_network_common::batching::BatchLimit::REACTION)
                    .at_setting("adaptive")?;
                Ok(())
            }
        }
    }

    /// Checks that template headers name no reserved header and that static
    /// template URLs resolve on the base origin, so a template cannot redirect
    /// a delivery to another host.
    fn validate_template_destinations(&self, base_url: &str) -> Result<()> {
        let Some(templates) = &self.output_templates else {
            return Ok(());
        };
        let configs = templates
            .default_template
            .iter()
            .chain(templates.routes.values());
        for config in configs {
            for spec in [&config.added, &config.updated, &config.deleted]
                .into_iter()
                .flatten()
            {
                for name in spec.extension.headers.keys() {
                    let name: reqwest::header::HeaderName =
                        name.parse().at_setting("outputTemplates")?;
                    drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(!RESERVED_HEADERS.contains(&name.as_str()), "outputTemplates", format!("template header {name} is supplied by the reaction and may not be templated"))?;
                }
                let url = &spec.extension.url;
                if !url.is_empty() && !url.contains("{{") {
                    routing::resolve_http_url(base_url, url)
                        .context("template url")
                        .at_setting("outputTemplates")?;
                }
            }
        }
        Ok(())
    }

    /// Runs the checks that depend on the incoming edges: template routes must name
    /// an output of this reaction, fully or by its last dotted segment (the rule
    /// changes are routed with).
    pub fn validate_outputs(&self, outputs: &ReactionOutputs) -> Result<()> {
        let routes = self
            .output_templates
            .iter()
            .flat_map(|templates| templates.routes.keys().map(String::as_str));
        drasi_template_common::routing::validate_routes(routes, outputs.aliases())?;
        Ok(())
    }

    /// Returns the base of the default destination, template URLs and
    /// `batchEndpoint`: `baseUrl` without a trailing `/`, or the origin of
    /// `url`.
    pub fn base_url(&self) -> Result<String> {
        Ok(match &self.base_url {
            Some(base) => base.trim_end_matches('/').to_owned(),
            None => reqwest::Url::parse(&self.url)?
                .origin()
                .ascii_serialization(),
        })
    }

    /// Returns the client TLS settings, validated when parsed.
    pub fn client_tls(&self) -> ClientTls {
        ClientTls {
            ca_pem: self.tls_ca_pem.clone(),
            certificate_pem: self.tls_client_certificate_pem.clone(),
            private_key_pem: self.tls_client_private_key_pem.clone(),
        }
    }
}

/// Parses `value` as an absolute http(s) URL with a host and no
/// credentials or fragment; `field` names it in the error.
pub(crate) fn check_url(value: &str, field: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value)
        .with_context(|| format!("{field} is not a URL"))
        .at_setting(field)?;
    drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        field,
        format!("{field} must be an http or https URL with a host and no credentials or fragment"),
    )?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OUTPUT_COMPONENT_ID: &str = "63d14bfc-2827-577e-aed6-d4e1f755df25";

    fn outputs() -> Value {
        json!({"q": {"component": OUTPUT_COMPONENT_ID, "port": "out"}})
    }

    fn with(field: Value) -> Value {
        let mut value = json!({"outputs": outputs(), "url":"http://localhost/events"});
        if let (Some(value), Some(field)) = (value.as_object_mut(), field.as_object()) {
            value.extend(field.clone());
        }
        value
    }

    #[test]
    fn defaults_are_published_exactly() -> Result<()> {
        let config = HttpReactionConfig::parse(
            json!({"outputs": outputs(), "url": "http://localhost/events"}),
        )?;
        assert_eq!(
            serde_json::to_value(config)?,
            json!({
                "outputs": outputs(), "url": "http://localhost/events", "headers": {},
                "timeoutMs": 60000, "connectTimeoutMs": 10000, "poolIdleTimeoutMs": 90000,
                "poolMaxIdlePerHost": 10,
                "onPermanentFailure": "stall", "successStatusCodes": [200, 201, 203, 204],
                "maxBatchBytes": 16777216, "maxRequestBytes": 33554432
            })
        );
        Ok(())
    }

    #[test]
    fn outputs_are_optional_aliases_and_old_keys_are_gone() -> Result<()> {
        let config = HttpReactionConfig::parse(json!({"url": "http://localhost/events"}))?;
        assert!(config.outputs.is_empty());
        assert!(serde_json::to_value(&config)?.get("outputs").is_none());
        for stale in [
            json!({"queryId": "q", "url": "http://localhost/events"}),
            json!({"producer": OUTPUT_COMPONENT_ID, "url": "http://localhost/events"}),
            json!({"outputs": {"q": {"component": OUTPUT_COMPONENT_ID, "stream": "q/out"}}, "url": "http://localhost/events"}),
            json!({"outputs": {"bad id": {"component": OUTPUT_COMPONENT_ID}}, "url": "http://localhost/events"}),
            // The graph owns retries; the reaction makes one attempt per request.
            json!({"maxRetries": 3, "url": "http://localhost/events"}),
            json!({"retryBudgetMs": 120000, "url": "http://localhost/events"}),
            json!({}),
        ] {
            assert!(HttpReactionConfig::parse(stale.clone()).is_err(), "{stale}");
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_fields() {
        for field in [
            json!({"maxRequestBytes":0}),
            json!({"headers":{"x-drasi-component":"other"}}),
            json!({"headers":{"X-Drasi-Port":"other"}}),
            json!({"headers":{"x-drasi-delivery-id":"other"}}),
            json!({"secretHeaders":{"x-drasi-delivery-id":"other"}}),
            json!({"headers":{"X-Custom":"one","x-custom":"two"}}),
            json!({"headers":{"x-key":"a"},"secretHeaders":{"X-Key":"b"}}),
            json!({"secretHeaders":{"X-Key":"a","x-key":"b"}}),
            json!({"headers":{"authorization":"Basic x"},"token":"t"}),
            json!({"headers":{"x-custom":"line\nbreak"}}),
            json!({"token":"line\nbreak"}),
            json!({"url":"ftp://localhost/events"}),
            json!({"url":"http://user:pass@localhost/events"}),
            json!({"connectTimeoutMs":0}),
            json!({"poolMaxIdlePerHost":1025}),
            json!({"successStatusCodes":[]}),
            json!({"successStatusCodes":[302]}),
            json!({"successStatusCodes":[200,200]}),
            json!({"tlsCaPem":"not pem"}),
            json!({"tlsClientCertificatePem":"not pem"}),
            json!({"outputTemplates":{"routes":{"q":{"adedd":{"template":"bad"}}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"templat":"bad"}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"headers":{"X-Drasi-Delivery-Id":"{{sequence}}"}}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"headers":{"x-drasi-component":"x"}}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"template":"{{unknownHelper after}}"}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"template":"{{> partial}}"}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"url":"http://elsewhere/x"}}}}),
            json!({"outputTemplates":{"defaultTemplate":{"added":{"method":"TRACE"}}}}),
        ] {
            let value = with(field);
            assert!(HttpReactionConfig::parse(value.clone()).is_err(), "{value}");
        }
    }

    #[test]
    fn secrets_normalize_and_never_print() -> Result<()> {
        let config = HttpReactionConfig::parse(with(json!({
            "token": "super-secret-token",
            "secretHeaders": {"X-Api-Key": "super-secret-key"},
            "headers": {"X-Visible": "plain"}
        })))?;
        assert_eq!(
            config
                .secret_headers
                .get("x-api-key")
                .map(SecretString::expose),
            Some("super-secret-key")
        );
        let debug = format!("{config:?}");
        assert!(!debug.contains("super-secret"), "{debug}");
        assert!(debug.contains("x-api-key") && debug.contains("plain"));
        let exposed = serde_json::to_value(&config)?;
        assert_eq!(exposed["token"], "super-secret-token");
        assert_eq!(exposed["secretHeaders"]["x-api-key"], "super-secret-key");
        Ok(())
    }
}
