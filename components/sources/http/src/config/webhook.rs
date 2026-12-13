// Copyright 2025 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The HTTP source's `webhooks` configuration: camelCase keys, and an
//! unknown key at any level is refused.

use drasi_plugin_sdk::contracts::{RefusesSetting, SecretString};
use serde::{Deserialize, Serialize};

pub use drasi_mapping_common::{
    EffectiveFromConfig, ElementTemplate, ElementType, MappingCondition, OperationType,
    SourceMapping as WebhookMapping, TimestampFormat,
};

/// The `webhooks` object: custom routes that replace the standard event
/// routes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WebhookConfig {
    /// The default policy for routing, parsing and mapping problems.
    #[serde(default)]
    pub error_behavior: ErrorBehavior,
    /// Cross-origin resource sharing for the webhook routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cors: Option<CorsConfig>,
    /// The routes, matched in order; at least one.
    pub routes: Vec<WebhookRoute>,
}

/// The `webhooks.cors` object.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CorsConfig {
    /// Whether the CORS layer is applied; defaults to `true`.
    #[serde(default = "default_cors_enabled")]
    pub enabled: bool,
    /// Allowed origins; defaults to `*`.
    #[serde(default = "default_cors_origins")]
    pub allow_origins: Vec<String>,
    /// Allowed request methods.
    #[serde(default = "default_cors_methods")]
    pub allow_methods: Vec<String>,
    /// Allowed request headers.
    #[serde(default = "default_cors_headers")]
    pub allow_headers: Vec<String>,
    /// Response headers exposed to the browser.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expose_headers: Vec<String>,
    /// Whether credentials are allowed; defaults to `false`.
    #[serde(default)]
    pub allow_credentials: bool,
    /// Milliseconds a browser may cache a preflight response; defaults to
    /// 3600000 (one hour). The `Access-Control-Max-Age` header carries whole
    /// seconds, rounded down.
    #[serde(default = "default_cors_max_age_ms")]
    pub max_age_ms: u64,
}

fn default_cors_enabled() -> bool {
    true
}
fn default_cors_origins() -> Vec<String> {
    vec!["*".to_string()]
}
fn default_cors_methods() -> Vec<String> {
    ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
        .into_iter()
        .map(String::from)
        .collect()
}
fn default_cors_headers() -> Vec<String> {
    ["Content-Type", "Authorization", "X-Requested-With"]
        .into_iter()
        .map(String::from)
        .collect()
}
fn default_cors_max_age_ms() -> u64 {
    3_600_000
}

impl Default for CorsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_origins: default_cors_origins(),
            allow_methods: default_cors_methods(),
            allow_headers: default_cors_headers(),
            expose_headers: Vec::new(),
            allow_credentials: false,
            max_age_ms: default_cors_max_age_ms(),
        }
    }
}

/// How a webhook route answers a routing, parsing or mapping problem (never
/// an authentication, capacity or admission failure). Durable requests
/// always reject partial mappings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub enum ErrorBehavior {
    /// Answers success with a warning message and admits nothing.
    #[default]
    AcceptAndLog,
    /// Answers success and admits nothing.
    AcceptAndSkip,
    /// Answers with an error status.
    Reject,
}

/// One webhook route: a path, its methods, authentication and mappings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WebhookRoute {
    /// The path pattern, starting with `/`; `:name` captures one segment and
    /// `*name` the rest of the path.
    pub path: String,
    /// Accepted methods; defaults to `POST`.
    #[serde(default = "default_methods")]
    pub methods: Vec<HttpMethod>,
    /// The route's authentication; absent leaves the route unauthenticated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
    /// Overrides [`WebhookConfig::error_behavior`] for this route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_behavior: Option<ErrorBehavior>,
    /// The mappings applied to each matching request; at least one.
    pub mappings: Vec<WebhookMapping>,
}

fn default_methods() -> Vec<HttpMethod> {
    vec![HttpMethod::Post]
}

/// An HTTP method a webhook route accepts, written in upper case.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
}

/// A webhook route's authentication; every configured check must pass.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuthConfig {
    /// An HMAC signature of the body, checked when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureConfig>,
    /// A bearer token, checked when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer: Option<BearerConfig>,
}

/// An HMAC signature check over the raw request body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SignatureConfig {
    /// The HMAC algorithm (key `type`).
    #[serde(rename = "type")]
    pub algorithm: SignatureAlgorithm,
    /// The HMAC key; a secret position.
    pub secret: SecretString,
    /// The request header carrying the signature.
    pub header: String,
    /// A prefix the header value carries before the signature
    /// (`sha256=`, for example).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// The signature's encoding; defaults to `hex`.
    #[serde(default)]
    pub encoding: SignatureEncoding,
}

/// The HMAC algorithm of a signature check.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum SignatureAlgorithm {
    /// HMAC-SHA1 (`hmacSha1`).
    HmacSha1,
    /// HMAC-SHA256 (`hmacSha256`).
    HmacSha256,
}

/// The encoding of a signature header value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SignatureEncoding {
    /// Hexadecimal (`hex`).
    #[default]
    Hex,
    /// Standard Base64 (`base64`).
    Base64,
}

/// A bearer-token check on the `Authorization` header.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BearerConfig {
    /// The expected token; a secret position.
    pub token: SecretString,
}

impl WebhookConfig {
    /// Checks the routes, their mappings and the CORS settings.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid route or setting.
    pub fn validate(&self) -> anyhow::Result<()> {
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.routes.is_empty(),
            "routes",
            "webhooks.routes cannot be empty",
        )?;
        for (idx, route) in self.routes.iter().enumerate() {
            route.validate().within(&format!("routes[{idx}]"))?;
        }
        if let Some(cors) = self.cors.as_ref().filter(|cors| cors.enabled) {
            let _ = crate::webhook::cors::build_cors_layer(cors).at_setting("cors")?;
        }
        Ok(())
    }
}

impl WebhookRoute {
    /// Checks the path, methods, authentication secrets and mappings.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting.
    pub fn validate(&self) -> anyhow::Result<()> {
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.path.is_empty(),
            "path",
            "path cannot be empty",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            self.path.starts_with('/'),
            "path",
            "path must start with '/'",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.methods.is_empty(),
            "methods",
            "methods cannot be empty",
        )?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !self.mappings.is_empty(),
            "mappings",
            "mappings cannot be empty",
        )?;
        if let Some(auth) = &self.auth {
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                auth.signature
                    .as_ref()
                    .is_none_or(|signature| !signature.secret.expose().is_empty()),
                "auth.signature.secret",
                "auth.signature.secret cannot be empty",
            )?;
            drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
                auth.bearer
                    .as_ref()
                    .is_none_or(|bearer| !bearer.token.expose().is_empty()),
                "auth.bearer.token",
                "auth.bearer.token cannot be empty",
            )?;
        }
        for (idx, mapping) in self.mappings.iter().enumerate() {
            mapping.validate().within(&format!("mappings[{idx}]"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cors_max_age_is_in_milliseconds() {
        let cors: CorsConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(cors.max_age_ms, 3_600_000);
        let cors: CorsConfig =
            serde_json::from_value(serde_json::json!({"maxAgeMs": 1500})).unwrap();
        assert_eq!(cors.max_age_ms, 1500);
        assert!(serde_json::from_value::<CorsConfig>(serde_json::json!({"maxAge": 3600})).is_err());
    }

    #[test]
    fn camel_case_round_trip_and_unknown_keys_refused_at_every_level() {
        let value = serde_json::json!({"errorBehavior":"reject",
        "cors":{"allowOrigins":["https://app.example"]},
        "routes":[{
            "path":"/events",
            "auth":{"bearer":{"token":"secret"}},
            "mappings":[{"elementType":"node","operation":"insert",
                "effectiveFrom":{"value":"{{payload.time}}","format":"unixMillis"},
                "template":{"id":"{{payload.id}}","labels":["Item"]}}]
        }]});
        let config: WebhookConfig = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(config.routes[0].mappings[0].element_type, ElementType::Node);
        let serialized = serde_json::to_value(&config).unwrap();
        assert_eq!(
            serialized["routes"][0]["mappings"][0]["elementType"],
            "node"
        );
        assert_eq!(serialized["errorBehavior"], "reject");
        for path in [
            &[][..],
            &["cors"][..],
            &["routes", "0"][..],
            &["routes", "0", "auth"][..],
            &["routes", "0", "auth", "bearer"][..],
            &["routes", "0", "mappings", "0"][..],
            &["routes", "0", "mappings", "0", "template"][..],
        ] {
            let mut invalid = value.clone();
            let mut object = &mut invalid;
            for key in path {
                object = match key.parse::<usize>() {
                    Ok(index) => &mut object[index],
                    Err(_) => &mut object[*key],
                };
            }
            object["bogus"] = serde_json::json!(1);
            assert!(
                serde_json::from_value::<WebhookConfig>(invalid).is_err(),
                "an unknown key under {path:?} is refused"
            );
        }
        for field in ["element_type", "effective_from", "operation_from"] {
            let mut invalid = value.clone();
            invalid["routes"][0]["mappings"][0][field] = serde_json::json!("invalid");
            assert!(serde_json::from_value::<WebhookConfig>(invalid).is_err());
        }
    }
}
