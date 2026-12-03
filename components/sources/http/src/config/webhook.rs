// Copyright 2025 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The HTTP source's `webhooks` configuration: camelCase keys, and an
//! unknown key at any level is refused.

use anyhow::Context;
use drasi_plugin_sdk::contracts::SecretString;
use serde::{Deserialize, Serialize};

pub use drasi_mapping_common::{
    EffectiveFromConfig, ElementTemplate, ElementType, MappingCondition, OperationType,
    SourceMapping as WebhookMapping, TimestampFormat,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WebhookConfig {
    #[serde(default)]
    pub error_behavior: ErrorBehavior,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cors: Option<CorsConfig>,
    pub routes: Vec<WebhookRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CorsConfig {
    #[serde(default = "default_cors_enabled")]
    pub enabled: bool,
    #[serde(default = "default_cors_origins")]
    pub allow_origins: Vec<String>,
    #[serde(default = "default_cors_methods")]
    pub allow_methods: Vec<String>,
    #[serde(default = "default_cors_headers")]
    pub allow_headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expose_headers: Vec<String>,
    #[serde(default)]
    pub allow_credentials: bool,
    #[serde(default = "default_cors_max_age")]
    pub max_age: u64,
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
fn default_cors_max_age() -> u64 {
    3600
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
            max_age: default_cors_max_age(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub enum ErrorBehavior {
    #[default]
    AcceptAndLog,
    AcceptAndSkip,
    Reject,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WebhookRoute {
    pub path: String,
    #[serde(default = "default_methods")]
    pub methods: Vec<HttpMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_behavior: Option<ErrorBehavior>,
    pub mappings: Vec<WebhookMapping>,
}

fn default_methods() -> Vec<HttpMethod> {
    vec![HttpMethod::Post]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuthConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer: Option<BearerConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SignatureConfig {
    #[serde(rename = "type")]
    pub algorithm: SignatureAlgorithm,
    /// The HMAC key; a secret position.
    pub secret: SecretString,
    pub header: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default)]
    pub encoding: SignatureEncoding,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum SignatureAlgorithm {
    HmacSha1,
    HmacSha256,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SignatureEncoding {
    #[default]
    Hex,
    Base64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BearerConfig {
    /// The expected token; a secret position.
    pub token: SecretString,
}

impl WebhookConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.routes.is_empty(),
            "Validation error: webhooks.routes cannot be empty"
        );
        for (idx, route) in self.routes.iter().enumerate() {
            route
                .validate()
                .with_context(|| format!("Validation error in route[{idx}]"))?;
        }
        if let Some(cors) = self.cors.as_ref().filter(|cors| cors.enabled) {
            let _ = crate::webhook::cors::build_cors_layer(cors)?;
        }
        Ok(())
    }
}

impl WebhookRoute {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.path.is_empty(), "path cannot be empty");
        anyhow::ensure!(self.path.starts_with('/'), "path must start with '/'");
        anyhow::ensure!(!self.methods.is_empty(), "methods cannot be empty");
        anyhow::ensure!(!self.mappings.is_empty(), "mappings cannot be empty");
        if let Some(auth) = &self.auth {
            anyhow::ensure!(
                auth.signature
                    .as_ref()
                    .is_none_or(|signature| !signature.secret.expose().is_empty()),
                "auth.signature.secret cannot be empty"
            );
            anyhow::ensure!(
                auth.bearer
                    .as_ref()
                    .is_none_or(|bearer| !bearer.token.expose().is_empty()),
                "auth.bearer.token cannot be empty"
            );
        }
        for (idx, mapping) in self.mappings.iter().enumerate() {
            mapping
                .validate()
                .with_context(|| format!("mappings[{idx}]"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
