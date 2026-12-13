// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration for `drasi.network/http-source`.

use anyhow::Result;
use drasi_plugin_sdk::contracts::RefusesSetting;
pub mod webhook;
use drasi_network_common::batching::{AdaptiveBatchSettings, BatchLimit};
use drasi_network_common::config::{self as shared, IngressConfig, ListenerSettings};
use drasi_plugin_sdk::contracts::StreamId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use webhook::WebhookConfig;

const MAX_BATCH_SIZE: usize = 1_048_576;

fn port() -> u16 {
    9000
}
fn message_bytes() -> usize {
    2 * 1024 * 1024
}
fn default_max_batch_size() -> usize {
    1024
}

/// Settings for one HTTP source.
///
/// Secret fields (`authToken`, `authTokenSecondary`, `tlsPrivateKeyPem`) are
/// supplied as host secret references and are never printed by `Debug`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpSourceConfig {
    /// Output stream identifier.
    pub stream: StreamId,
    /// TCP port; zero requests an available port.
    #[serde(default = "port")]
    pub port: u16,
    /// Request-body and admission deadline in milliseconds.
    #[serde(default = "shared::timeout_ms")]
    pub timeout_ms: u64,
    /// Maximum simultaneous admitting requests; also the volatile queue bound.
    #[serde(default = "shared::ingress_capacity")]
    pub ingress_capacity: usize,
    /// Maximum request-body size in bytes.
    #[serde(default = "message_bytes")]
    pub max_message_bytes: usize,
    /// Maximum events in one batch request.
    #[serde(default = "default_max_batch_size")]
    pub max_batch_size: usize,
    /// Address, connection limits, header deadline, tokens, rate limit and
    /// TLS (top-level keys).
    #[serde(flatten)]
    pub listener: ListenerSettings,
    /// Bounded volatile prefetch; absent disables it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<AdaptiveBatchSettings>,
    /// Custom webhook routes; when present they replace the standard event
    /// routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhooks: Option<WebhookConfig>,
}

/// The published `webhooks` object, described to its leaves. Route
/// authentication secrets are secret positions, so the Host resolves secret
/// references there.
fn webhooks_option() -> drasi_plugin_sdk::config::Field {
    use drasi_plugin_sdk::contracts::ChangeClass;
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    use serde_json::json;
    let behavior = || ["acceptAndLog", "acceptAndSkip", "reject"].map(|behavior| json!(behavior));
    let strings = |name: &str, required: bool, description: &str| {
        Field::array(
            name,
            required,
            description,
            Field::item(String, "One value."),
        )
    };
    let condition = Schema::new([
        Field::new("header", String, false, "A request header to test."),
        Field::new(
            "field",
            String,
            false,
            "A payload path (dot notation) to test.",
        ),
        Field::new("equals", String, false, "The value must equal this."),
        Field::new("contains", String, false, "The value must contain this."),
        Field::new(
            "regex",
            String,
            false,
            "The value must match this regular expression.",
        ),
    ]);
    let operations = || ["insert", "update", "delete"].map(|operation| json!(operation));
    let template = Schema::new([
        Field::new("id", String, true, "Template of the element ID."),
        strings("labels", true, "Templates of the element labels."),
        Field::new(
            "properties",
            Json,
            false,
            "Property templates: an object of templates, or one template that renders an object.",
        ),
        Field::new(
            "from",
            String,
            false,
            "Template of a relation's start node ID.",
        ),
        Field::new("to", String, false, "Template of a relation's end node ID."),
    ]);
    let mapping = Schema::new([
        Field::object("when", false, "When this mapping applies.", condition),
        Field::new("operation", String, false, "The change operation: insert, update or delete.")
            .allowed(operations()),
        Field::new(
            "operationFrom",
            String,
            false,
            "A payload path whose value selects the operation through operationMap.",
        ),
        Field::map(
            "operationMap",
            false,
            "Maps values found at operationFrom to insert, update or delete.",
            Field::item(String, "An operation.").allowed(operations()),
        ),
        Field::new("elementType", String, true, "node or relation.")
            .allowed([json!("node"), json!("relation")]),
        Field::new(
            "effectiveFrom",
            Json,
            false,
            "The change time: a template string, or {value, format} with format iso8601, unixSeconds, unixMillis or unixNanos.",
        ),
        Field::object("template", true, "The element to produce.", template),
    ]);
    let cors = Schema::new([
        Field::new(
            "enabled",
            Boolean,
            false,
            "Whether CORS headers are served.",
        )
        .default(true),
        strings(
            "allowOrigins",
            false,
            "Allowed origins; none by default, so a browser on another origin is refused until it is listed. [\"*\"] allows every origin.",
        )
        .default(json!([])),
        strings("allowMethods", false, "Allowed methods.")
            .default(json!(["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"])),
        strings("allowHeaders", false, "Allowed request headers.").default(json!([
            "Content-Type",
            "Authorization",
            "X-Requested-With"
        ])),
        strings(
            "exposeHeaders",
            false,
            "Response headers exposed to the browser.",
        ),
        Field::new(
            "allowCredentials",
            Boolean,
            false,
            "Whether credentials are allowed.",
        )
        .default(false),
        Field::new(
            "maxAgeMs",
            Integer,
            false,
            "Preflight cache duration in milliseconds; the Access-Control-Max-Age header carries whole seconds.",
        )
        .default(3_600_000)
        .minimum(0),
    ]);
    let signature = Schema::new([
        Field::new("type", String, true, "hmacSha1 or hmacSha256.")
            .allowed([json!("hmacSha1"), json!("hmacSha256")]),
        Field::new("secret", String, true, "The HMAC key.").secret(),
        Field::new(
            "header",
            String,
            true,
            "The request header that carries the signature.",
        ),
        Field::new(
            "prefix",
            String,
            false,
            "A prefix before the encoded signature, such as sha256=.",
        ),
        Field::new("encoding", String, false, "hex or base64.")
            .default(json!("hex"))
            .allowed([json!("hex"), json!("base64")]),
    ]);
    let bearer = Schema::new([Field::new(
        "token",
        String,
        true,
        "The expected bearer token (the scheme is case-insensitive).",
    )
    .secret()]);
    let auth = Schema::new([
        Field::object(
            "signature",
            false,
            "An HMAC signature of the request body.",
            signature,
        ),
        Field::object(
            "bearer",
            false,
            "A bearer token in the Authorization header.",
            bearer,
        ),
    ]);
    let route = Schema::new([
        Field::new(
            "path",
            String,
            true,
            "The route path; it starts with / and may contain {name} parameters.",
        ),
        Field::new(
            "methods",
            Array,
            false,
            "HTTP methods accepted (GET, POST, PUT, PATCH, DELETE).",
        )
        .default(json!(["POST"])),
        Field::object(
            "auth",
            false,
            "Authentication; when both are configured, both must pass.",
            auth,
        ),
        Field::new(
            "errorBehavior",
            String,
            false,
            "Overrides the routes' errorBehavior.",
        )
        .allowed(behavior()),
        Field::array(
            "mappings",
            true,
            "Payload-to-graph mappings, tried in order (see CONFIGURATION.md).",
            Field::item(Object, "One mapping.").members(mapping),
        ),
    ]);
    // Routes are resolved per request, so they change in place; CORS and
    // whether webhooks replace the standard routes are bound when the
    // listener starts.
    let webhooks = Schema::new([
        Field::new(
            "errorBehavior",
            String,
            false,
            "What a mapping or routing problem does: acceptAndLog, acceptAndSkip or reject.",
        )
        .default(json!("acceptAndLog"))
        .allowed(behavior())
        .change(ChangeClass::Live),
        Field::object("cors", false, "CORS settings (see CONFIGURATION.md).", cors),
        Field::array(
            "routes",
            true,
            "Webhook routes.",
            Field::item(Object, "One route.").members(route),
        )
        .change(ChangeClass::Live),
    ]);
    Field::object(
        "webhooks",
        false,
        "Custom webhook routes with authentication, JSON/XML/YAML/text parsing, conditions, mapping, timestamps and CORS. When present, replaces the standard event routes. See CONFIGURATION.md.",
        webhooks,
    )
    .change(ChangeClass::Runtime)
}

impl HttpSourceConfig {
    /// Returns the published configuration schema.
    pub fn definition() -> drasi_plugin_sdk::config::Schema {
        use drasi_plugin_sdk::contracts::ChangeClass;
        use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
        let mut fields = shared::ingress_options(
            port(),
            message_bytes(),
            "Maximum HTTP request-body size in bytes.",
            "Deadline in milliseconds for a client to send complete request headers; bounds slow clients and graceful shutdown.",
        );
        fields.extend([
            Field::new("maxBatchSize", Integer, false, "Maximum events in one batch request.").default(default_max_batch_size()).minimum(1).maximum(MAX_BATCH_SIZE as u64).change(ChangeClass::Live),
            Field::new("adaptive", Object, false, &AdaptiveBatchSettings::field_description("Bounded prefetch in volatile mode using throughput tiers; each event remains a separate graph envelope. Not allowed with durable admission.", "ingressCapacity")).change(ChangeClass::Runtime),
            webhooks_option(),
        ]);
        Schema::new(fields)
    }

    /// Parses and validates a configuration object.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or a value that
    /// [`Self::validate`] refuses.
    pub fn from_value(value: Value) -> Result<Self> {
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
        self.listener.validate()?;
        self.ingress()?.validate()?;
        self.adaptive_settings()?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            (1..=MAX_BATCH_SIZE).contains(&self.max_batch_size),
            "maxBatchSize",
            "maxBatchSize must be in 1..=1048576",
        )?;
        if let Some(webhooks) = &self.webhooks {
            webhooks.validate().within("webhooks")?;
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                webhooks
                    .routes
                    .iter()
                    .all(|route| route.mappings.len() <= self.max_batch_size),
                "webhooks",
                "webhook mapping count exceeds maxBatchSize",
            )?;
            for (idx, route) in webhooks.routes.iter().enumerate() {
                drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                    route.path != "/health" && !route.path.starts_with("/sources/"),
                    format!("webhooks.routes[{idx}].path"),
                    format!(
                        "webhook route {} collides with a built-in route (/health or /sources/...)",
                        route.path
                    ),
                )?;
            }
        }
        Ok(())
    }

    /// Returns whether custom webhook routes replace the standard event routes.
    pub fn webhook_mode(&self) -> bool {
        self.webhooks.is_some()
    }

    /// Returns the shared ingress settings of this source.
    ///
    /// # Errors
    ///
    /// Returns an error if the listener's security settings are invalid.
    pub fn ingress(&self) -> Result<IngressConfig> {
        Ok(IngressConfig {
            stream: self.stream.clone(),
            host: self.listener.host.clone(),
            port: self.port,
            timeout_ms: self.timeout_ms,
            ingress_capacity: self.ingress_capacity,
            max_message_bytes: self.max_message_bytes,
            max_connections: self.listener.max_connections,
            security: self.listener.security()?,
        })
    }

    /// Refuses unauthenticated exposure on a non-loopback address. `durable`
    /// states whether the source has a durable admission binding, in which
    /// case the token-protected admission routes also admit data.
    ///
    /// # Errors
    ///
    /// Returns an error if a route that admits data would be reachable on a
    /// non-loopback address without `authToken` or `allowUnauthenticated: true`.
    pub fn validate_exposure(&self, durable: bool) -> Result<()> {
        self.listener
            .validate_exposure(!self.webhook_mode() || durable)?;
        if let Some(webhooks) = &self.webhooks {
            if !self.listener.ip()?.is_loopback() && !self.listener.allow_unauthenticated {
                for (index, route) in webhooks.routes.iter().enumerate() {
                    drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                        route
                            .auth
                            .as_ref()
                            .is_some_and(|auth| auth.signature.is_some() || auth.bearer.is_some()),
                        format!("webhooks.routes[{index}].auth"),
                        format!(
                            "webhook route {} has no authentication; a non-loopback listener requires route authentication or allowUnauthenticated: true",
                            route.path
                        ),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Returns the shared adaptive settings, validated against `ingressCapacity`.
    pub(crate) fn adaptive_settings(&self) -> Result<Option<&AdaptiveBatchSettings>> {
        if let Some(adaptive) = &self.adaptive {
            adaptive.validate(BatchLimit::ingress(self.ingress_capacity))?;
        }
        Ok(self.adaptive.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_serialize_explicitly_and_bind_loopback() -> Result<()> {
        let config = HttpSourceConfig::from_value(json!({"stream":"events/out"}))?;
        assert_eq!(
            serde_json::to_value(config)?,
            json!({
                "stream":"events/out", "host":"127.0.0.1",
                "port":9000, "timeoutMs":60000, "ingressCapacity":1024,
                "maxMessageBytes":2097152, "maxBatchSize":1024, "maxConnections":1024,
                "headerReadTimeoutMs":10000, "allowUnauthenticated":false
            })
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_settings() {
        for field in [
            json!({"adaptive":{"minBatchSize":0}}),
            json!({"adaptive":{"maxBatchSize":2000}}),
            json!({"adaptive":{"unknown":1}}),
            json!({"adaptiveEnabled":true}),
            json!({"maxBatchSize":0}),
            json!({"maxBatchEvents":4}),
            json!({"maxBatchSize":null}),
            json!({"maxMessageBytes":0}),
            json!({"ingressCapacity":0}),
            json!({"maxConnections":0}),
            json!({"headerReadTimeoutMs":0}),
            json!({"timeoutMs":0}),
            json!({"host":"localhost"}),
            json!({"authToken":"short"}),
            json!({"authTokenSecondary":"0123456789abcdef"}),
            json!({"rateLimitBurst":4}),
            json!({"tlsCertificatePem":"x"}),
            json!({"sourceId":"nested/source"}),
            json!({"unknown":true}),
            json!({"webhooks":{"errorBehavior":"accept_and_log","routes":[]}}),
        ] {
            let mut value = json!({"stream":"events/out"});
            value
                .as_object_mut()
                .expect("object")
                .extend(field.as_object().expect("object").clone());
            assert!(
                HttpSourceConfig::from_value(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn non_loopback_exposure_requires_authentication() -> Result<()> {
        let open = HttpSourceConfig::from_value(json!({"stream":"s","host":"0.0.0.0"}))?;
        assert!(open.validate_exposure(false).is_err());
        let token = HttpSourceConfig::from_value(
            json!({"stream":"s","host":"0.0.0.0","authToken":"0123456789abcdef"}),
        )?;
        token.validate_exposure(true)?;
        let opted_in = HttpSourceConfig::from_value(
            json!({"stream":"s","host":"0.0.0.0","allowUnauthenticated":true}),
        )?;
        opted_in.validate_exposure(true)?;
        let webhook = |auth: Value| {
            HttpSourceConfig::from_value(
                json!({"stream":"s","host":"0.0.0.0","webhooks":{"routes":[{
                    "path":"/hook","methods":["POST"],"auth":auth,
                    "mappings":[{"operation":"insert","elementType":"node","template":{"id":"{{payload.id}}","labels":["A"]}}]
                }]}}),
            )
        };
        // Volatile webhook mode relies on route authentication, not the token.
        assert!(webhook(Value::Null)?.validate_exposure(false).is_err());
        webhook(json!({"bearer":{"token":"hook-token"}}))?.validate_exposure(false)?;
        // Durable webhook mode also exposes the admission routes.
        assert!(webhook(json!({"bearer":{"token":"hook-token"}}))?
            .validate_exposure(true)
            .is_err());
        Ok(())
    }

    #[test]
    fn webhook_routes_cannot_shadow_built_in_routes() {
        for path in ["/health", "/sources/x/events"] {
            let value = json!({"stream":"s","webhooks":{"routes":[{
                "path":path,"methods":["POST"],
                "mappings":[{"operation":"insert","elementType":"node","template":{"id":"{{payload.id}}","labels":["A"]}}]
            }]}});
            assert!(HttpSourceConfig::from_value(value).is_err(), "{path}");
        }
    }
}
