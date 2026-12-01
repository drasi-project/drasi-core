// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration for `drasi.network/http-source`.

use anyhow::{ensure, Result};
use drasi_contracts::StreamId;
pub use drasi_http_common::webhook::config::WebhookConfig;
use drasi_network_common::batching::{AdaptiveBatchSettings, BatchLimit};
use drasi_network_common::config::{self as shared, IngressConfig, SecretString, SecuritySettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_BATCH_EVENTS: usize = 1_048_576;

fn port() -> u16 {
    9000
}
fn message_bytes() -> usize {
    2 * 1024 * 1024
}
fn batch_events() -> usize {
    1024
}
fn header_read_timeout_ms() -> u64 {
    10_000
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
    /// Literal IP address to listen on.
    #[serde(default = "shared::host")]
    pub host: String,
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
    #[serde(default = "batch_events")]
    pub max_batch_events: usize,
    /// Maximum simultaneously open connections.
    #[serde(default = "shared::max_connections")]
    pub max_connections: usize,
    /// Deadline for a client to send complete request headers.
    #[serde(default = "header_read_timeout_ms")]
    pub header_read_timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<SecretString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token_secondary: Option<SecretString>,
    #[serde(default)]
    pub allow_unauthenticated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_per_second: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_burst: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_certificate_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_private_key_pem: Option<SecretString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_ca_pem: Option<String>,
    /// Bounded volatile prefetch; absent disables it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<AdaptiveBatchSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "drasi_http_common::webhook::dto::optional"
    )]
    pub webhooks: Option<WebhookConfig>,
}

/// The published `webhooks` object. Route authentication secrets are secret
/// positions, so the Host resolves secret references there; mappings and
/// CORS stay opaque objects (CONFIGURATION.md describes them).
fn webhooks_option() -> drasi_plugin_sdk::ConfigOption {
    use drasi_plugin_sdk::{ConfigDefinition, ConfigOption as Field, ConfigType::*};
    use serde_json::json;
    let behavior =
        || ["accept_and_log", "accept_and_skip", "reject"].map(|behavior| json!(behavior));
    let signature = ConfigDefinition::try_new([
        Field::new("type", String, true, "hmac-sha1 or hmac-sha256.")
            .allowed([json!("hmac-sha1"), json!("hmac-sha256")]),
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
    ])
    .expect("constant webhook signature configuration");
    let bearer = ConfigDefinition::try_new([Field::new(
        "token",
        String,
        true,
        "The expected bearer token (the scheme is case-insensitive).",
    )
    .secret()])
    .expect("constant webhook bearer configuration");
    let auth = ConfigDefinition::try_new([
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
    ])
    .expect("constant webhook authentication configuration");
    let route = ConfigDefinition::try_new([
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
        Field::new(
            "mappings",
            Array,
            true,
            "Payload-to-graph mappings (see CONFIGURATION.md).",
        ),
    ])
    .expect("constant webhook route configuration");
    let webhooks = ConfigDefinition::try_new([
        Field::new(
            "errorBehavior",
            String,
            false,
            "What a mapping or routing problem does: accept_and_log, accept_and_skip or reject.",
        )
        .default(json!("accept_and_log"))
        .allowed(behavior()),
        Field::new(
            "cors",
            Object,
            false,
            "CORS settings (see CONFIGURATION.md).",
        ),
        Field::array(
            "routes",
            true,
            "Webhook routes.",
            Field::item(Object, "One route.").members(route),
        ),
    ])
    .expect("constant webhooks configuration");
    Field::object(
        "webhooks",
        false,
        "Custom webhook routes with authentication, JSON/XML/YAML/text parsing, conditions, mapping, timestamps and CORS. When present, replaces the standard event routes. See CONFIGURATION.md.",
        webhooks,
    )
}

impl HttpSourceConfig {
    pub fn definition() -> drasi_plugin_sdk::ConfigDefinition {
        use drasi_plugin_sdk::{ConfigDefinition, ConfigOption as Field, ConfigType::*};
        let mut fields = shared::ingress_options(
            port(),
            message_bytes(),
            "Maximum HTTP request-body size in bytes.",
        );
        fields.extend([
            Field::new("maxBatchEvents", Integer, false, "Maximum events in one batch request.").default(batch_events()).minimum(1).maximum(MAX_BATCH_EVENTS as u64),
            Field::new("headerReadTimeoutMs", Integer, false, "Deadline in milliseconds for a client to send complete request headers; bounds slow clients and graceful shutdown.").default(header_read_timeout_ms()).minimum(1).maximum(600_000),
            Field::new("adaptive", Object, false, &AdaptiveBatchSettings::field_description("Bounded prefetch in volatile mode using throughput tiers; each event remains a separate graph envelope. Not allowed with durable admission.", "ingressCapacity")),
            webhooks_option(),
        ]);
        ConfigDefinition::try_new(fields)
            .unwrap_or_else(|error| unreachable!("constant HTTP source configuration: {error}"))
    }

    pub fn from_value(value: Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        self.ingress()?.validate()?;
        self.adaptive_settings()?;
        ensure!(
            (1..=MAX_BATCH_EVENTS).contains(&self.max_batch_events),
            "maxBatchEvents must be in 1..=1048576"
        );
        ensure!(
            (1..=600_000).contains(&self.header_read_timeout_ms),
            "headerReadTimeoutMs must be in 1..=600000"
        );
        if let Some(webhooks) = &self.webhooks {
            webhooks.validate()?;
            ensure!(
                webhooks
                    .routes
                    .iter()
                    .all(|route| route.mappings.len() <= self.max_batch_events),
                "webhook mapping count exceeds maxBatchEvents"
            );
            for route in &webhooks.routes {
                ensure!(
                    route.path != "/health" && !route.path.starts_with("/sources/"),
                    "webhook route {} collides with a built-in route (/health or /sources/...)",
                    route.path
                );
            }
        }
        Ok(())
    }

    /// Whether custom webhook routes replace the standard event routes.
    pub fn webhook_mode(&self) -> bool {
        self.webhooks.is_some()
    }

    pub fn ingress(&self) -> Result<IngressConfig> {
        let security = SecuritySettings {
            auth_token: self.auth_token.as_ref(),
            auth_token_secondary: self.auth_token_secondary.as_ref(),
            allow_unauthenticated: self.allow_unauthenticated,
            rate_limit_per_second: self.rate_limit_per_second,
            rate_limit_burst: self.rate_limit_burst,
            tls_certificate_pem: self.tls_certificate_pem.as_deref(),
            tls_private_key_pem: self.tls_private_key_pem.as_ref(),
            tls_client_ca_pem: self.tls_client_ca_pem.as_deref(),
        }
        .build()?;
        Ok(IngressConfig {
            stream: self.stream.clone(),
            host: self.host.clone(),
            port: self.port,
            timeout_ms: self.timeout_ms,
            ingress_capacity: self.ingress_capacity,
            max_message_bytes: self.max_message_bytes,
            max_connections: self.max_connections,
            security,
        })
    }

    /// Refuses unauthenticated exposure on a non-loopback address. `durable`
    /// states whether the source has a durable admission binding, in which
    /// case the token-protected admission routes also admit data.
    pub fn validate_exposure(&self, durable: bool) -> Result<()> {
        let ingress = self.ingress()?;
        ingress.validate_exposure(!self.webhook_mode() || durable)?;
        if let Some(webhooks) = &self.webhooks {
            if !ingress.ip()?.is_loopback() && !self.allow_unauthenticated {
                for route in &webhooks.routes {
                    ensure!(
                        route
                            .auth
                            .as_ref()
                            .is_some_and(|auth| auth.signature.is_some() || auth.bearer.is_some()),
                        "webhook route {} has no authentication; a non-loopback listener requires route authentication or allowUnauthenticated: true",
                        route.path
                    );
                }
            }
        }
        Ok(())
    }

    /// The shared adaptive settings, validated against `ingressCapacity`.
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
                "maxMessageBytes":2097152, "maxBatchEvents":1024, "maxConnections":1024,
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
            json!({"maxBatchEvents":0}),
            json!({"maxBatchEvents":null}),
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
