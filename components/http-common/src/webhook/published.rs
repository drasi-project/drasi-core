// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published HTTP camelCase configuration, resolved to runtime mapping
//! types without importing a plugin SDK or a secret resolver.

use super::config::*;
use drasi_contracts::SecretString;
use drasi_mapping_common::SourceMapping;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedWebhook {
    #[serde(default)]
    error_behavior: ErrorBehavior,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cors: Option<PublishedCors>,
    routes: Vec<PublishedRoute>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedRoute {
    path: String,
    #[serde(default = "methods")]
    methods: Vec<HttpMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth: Option<PublishedAuth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error_behavior: Option<ErrorBehavior>,
    mappings: Vec<PublishedMapping>,
}
fn methods() -> Vec<HttpMethod> {
    vec![HttpMethod::Post]
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedAuth {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signature: Option<PublishedSignature>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bearer: Option<PublishedBearer>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedSignature {
    #[serde(rename = "type")]
    algorithm: SignatureAlgorithm,
    secret: SecretString,
    header: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(default)]
    encoding: SignatureEncoding,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedBearer {
    token: SecretString,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishedCors {
    #[serde(default = "enabled")]
    enabled: bool,
    #[serde(default = "origins")]
    allow_origins: Vec<String>,
    #[serde(default = "cors_methods")]
    allow_methods: Vec<String>,
    #[serde(default = "headers")]
    allow_headers: Vec<String>,
    #[serde(default)]
    expose_headers: Vec<String>,
    #[serde(default)]
    allow_credentials: bool,
    #[serde(default = "max_age")]
    max_age: u64,
}
fn enabled() -> bool {
    true
}
fn origins() -> Vec<String> {
    CorsConfig::default().allow_origins
}
fn cors_methods() -> Vec<String> {
    CorsConfig::default().allow_methods
}
fn headers() -> Vec<String> {
    CorsConfig::default().allow_headers
}
fn max_age() -> u64 {
    CorsConfig::default().max_age
}

#[derive(Serialize)]
#[serde(transparent)]
struct PublishedMapping(SourceMapping);
impl<'de> Deserialize<'de> for PublishedMapping {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        fn fields(value: &serde_json::Value, allowed: &[&str]) -> Result<(), String> {
            let object = value
                .as_object()
                .ok_or_else(|| "expected a mapping object".to_owned())?;
            for key in object.keys() {
                if !allowed.contains(&key.as_str()) {
                    return Err(format!("unknown HTTP mapping field {key}"));
                }
            }
            Ok(())
        }
        fields(
            &value,
            &[
                "when",
                "operation",
                "operationFrom",
                "operationMap",
                "elementType",
                "effectiveFrom",
                "template",
            ],
        )
        .map_err(serde::de::Error::custom)?;
        if let Some(condition) = value.get("when").filter(|value| !value.is_null()) {
            fields(
                condition,
                &["header", "field", "equals", "contains", "regex"],
            )
            .map_err(serde::de::Error::custom)?;
        }
        if let Some(template) = value.get("template") {
            fields(template, &["id", "labels", "properties", "from", "to"])
                .map_err(serde::de::Error::custom)?;
        }
        if let Some(timestamp) = value.get("effectiveFrom").filter(|value| value.is_object()) {
            fields(timestamp, &["value", "format"]).map_err(serde::de::Error::custom)?;
        }
        serde_json::from_value(value)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl From<PublishedWebhook> for WebhookConfig {
    fn from(published: PublishedWebhook) -> Self {
        Self {
            error_behavior: published.error_behavior,
            cors: published.cors.map(|cors| CorsConfig {
                enabled: cors.enabled,
                allow_origins: cors.allow_origins,
                allow_methods: cors.allow_methods,
                allow_headers: cors.allow_headers,
                expose_headers: cors.expose_headers,
                allow_credentials: cors.allow_credentials,
                max_age: cors.max_age,
            }),
            routes: published
                .routes
                .into_iter()
                .map(|route| WebhookRoute {
                    path: route.path,
                    methods: route.methods,
                    error_behavior: route.error_behavior,
                    auth: route.auth.map(|auth| AuthConfig {
                        signature: auth.signature.map(|signature| SignatureConfig {
                            algorithm: signature.algorithm,
                            secret: signature.secret,
                            header: signature.header,
                            prefix: signature.prefix,
                            encoding: signature.encoding,
                        }),
                        bearer: auth.bearer.map(|bearer| BearerConfig {
                            token: bearer.token,
                        }),
                    }),
                    mappings: route
                        .mappings
                        .into_iter()
                        .map(|mapping| mapping.0)
                        .collect(),
                })
                .collect(),
        }
    }
}

impl TryFrom<&WebhookConfig> for PublishedWebhook {
    type Error = serde_json::Error;
    fn try_from(config: &WebhookConfig) -> Result<Self, Self::Error> {
        let routes = config
            .routes
            .iter()
            .map(|route| {
                let mappings = route
                    .mappings
                    .iter()
                    .map(|mapping| PublishedMapping(mapping.clone()))
                    .collect::<Vec<_>>();
                Ok(PublishedRoute {
                    path: route.path.clone(),
                    methods: route.methods.clone(),
                    error_behavior: route.error_behavior.clone(),
                    auth: route.auth.as_ref().map(|auth| PublishedAuth {
                        signature: auth.signature.as_ref().map(|signature| PublishedSignature {
                            algorithm: signature.algorithm.clone(),
                            secret: signature.secret.clone(),
                            header: signature.header.clone(),
                            prefix: signature.prefix.clone(),
                            encoding: signature.encoding.clone(),
                        }),
                        bearer: auth.bearer.as_ref().map(|bearer| PublishedBearer {
                            token: bearer.token.clone(),
                        }),
                    }),
                    mappings,
                })
            })
            .collect::<Result<Vec<_>, Self::Error>>()?;
        Ok(Self {
            error_behavior: config.error_behavior.clone(),
            cors: config.cors.as_ref().map(|cors| PublishedCors {
                enabled: cors.enabled,
                allow_origins: cors.allow_origins.clone(),
                allow_methods: cors.allow_methods.clone(),
                allow_headers: cors.allow_headers.clone(),
                expose_headers: cors.expose_headers.clone(),
                allow_credentials: cors.allow_credentials,
                max_age: cors.max_age,
            }),
            routes,
        })
    }
}

pub mod optional {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        config: &Option<WebhookConfig>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        config
            .as_ref()
            .map(PublishedWebhook::try_from)
            .transpose()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<WebhookConfig>, D::Error> {
        Option::<PublishedWebhook>::deserialize(deserializer).map(|value| value.map(Into::into))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Serialize, Deserialize)]
    struct Configuration {
        #[serde(with = "optional")]
        webhooks: Option<WebhookConfig>,
    }
    #[test]
    fn published_form_round_trips_without_internal_field_aliases() {
        let value = serde_json::json!({"webhooks":{"errorBehavior":"reject","routes":[{
            "path":"/events","mappings":[{"elementType":"node","operation":"insert",
                "effectiveFrom":{"value":"{{payload.time}}","format":"unix_millis"},
                "template":{"id":"{{payload.id}}","labels":["Item"]}}]
        }]}});
        let config: Configuration = serde_json::from_value(value.clone()).unwrap();
        let serialized = serde_json::to_value(&config).unwrap();
        assert_eq!(
            serialized["webhooks"]["routes"][0]["mappings"][0]["elementType"],
            "node"
        );
        assert_eq!(
            config.webhooks.as_ref().unwrap().routes[0].mappings[0].element_type,
            ElementType::Node
        );
        for field in ["element_type", "effective_from", "operation_from"] {
            let mut invalid = value.clone();
            invalid["webhooks"]["routes"][0]["mappings"][0][field] = serde_json::json!("invalid");
            assert!(serde_json::from_value::<Configuration>(invalid).is_err());
        }
    }
}
