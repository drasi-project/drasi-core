// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration shorthand: plain JSON configuration in which environment and
//! secret references may appear at any depth, converted to the graph's
//! [`ConfigurationValue`]s.

use super::*;

/// The resources configuration shorthand resolves through. Environment
/// references become `env:NAME` keys, which the `configuration` entry
/// resolves, and secret references `secret:NAME` keys, which a `secretStore`
/// resource resolves.
///
/// Recognised forms, at any depth:
///
/// - `"${NAME}"`: the environment variable `NAME`; it must be set.
/// - `"${NAME:-default}"`: `NAME`, or `"default"` when it is unset.
/// - `{"kind": "EnvironmentVariable", "name": "NAME", "default": value}`, with
///   an optional `default`.
/// - `{"kind": "Secret", "name": "NAME"}`: a secret reference.
///
/// Only whole strings are references; `"prefix ${NAME}"` stays a literal.
/// A string resolved for an integer, number or boolean position is converted
/// to that type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigurationReferences {
    environment: ResourceId,
    secrets: ResourceId,
}

impl ConfigurationReferences {
    /// Resolve environment and secret references through `resource`, such as
    /// a `configuration` entry; see [`Self::with_secrets`].
    pub fn new(resource: ResourceId) -> Self {
        Self {
            secrets: resource.clone(),
            environment: resource,
        }
    }

    /// Resolve secret references through `resource`, such as a
    /// `secretStore` resource, instead of the environment resource.
    pub fn with_secrets(mut self, resource: ResourceId) -> Self {
        self.secrets = resource;
        self
    }

    /// Convert one configuration object.
    pub fn configuration(
        &self,
        configuration: serde_json::Value,
    ) -> Result<BTreeMap<Arc<str>, ConfigurationValue>> {
        let serde_json::Value::Object(object) = configuration else {
            anyhow::bail!("component configuration must be an object");
        };
        object
            .into_iter()
            .map(|(name, value)| Ok((Arc::from(name.as_str()), self.value(value)?)))
            .collect()
    }

    /// Convert one value. A value without references stays one literal.
    pub fn value(&self, value: serde_json::Value) -> Result<ConfigurationValue> {
        if let Some(reference) = self.reference(&value)? {
            return Ok(reference);
        }
        let converted = match value {
            serde_json::Value::Object(object) => ConfigurationValue::Object(
                object
                    .into_iter()
                    .map(|(name, value)| Ok((Arc::from(name.as_str()), self.value(value)?)))
                    .collect::<Result<_>>()?,
            ),
            serde_json::Value::Array(items) => ConfigurationValue::Array(
                items
                    .into_iter()
                    .map(|value| self.value(value))
                    .collect::<Result<_>>()?,
            ),
            value => return Ok(ConfigurationValue::Literal(value)),
        };
        Ok(match converted.literal() {
            Some(value) => ConfigurationValue::Literal(value),
            None => converted,
        })
    }

    fn reference(&self, value: &serde_json::Value) -> Result<Option<ConfigurationValue>> {
        match value {
            serde_json::Value::String(text) => {
                let Some(inner) = text
                    .strip_prefix("${")
                    .and_then(|rest| rest.strip_suffix('}'))
                else {
                    return Ok(None);
                };
                Ok(Some(match inner.split_once(":-") {
                    Some((name, default)) => self.environment(name, Some(default.into()))?,
                    None => self.environment(inner, None)?,
                }))
            }
            serde_json::Value::Object(object) => {
                let kind = object.get("kind").and_then(serde_json::Value::as_str);
                let name = object.get("name").and_then(serde_json::Value::as_str);
                let (Some(kind), Some(name)) = (kind, name) else {
                    return Ok(None);
                };
                let keys = object.keys().map(String::as_str);
                match kind {
                    "EnvironmentVariable"
                        if keys
                            .clone()
                            .all(|key| matches!(key, "kind" | "name" | "default")) =>
                    {
                        self.environment(name, object.get("default").cloned())
                            .map(Some)
                    }
                    "Secret" if keys.clone().all(|key| matches!(key, "kind" | "name")) => {
                        anyhow::ensure!(valid_name(name), "invalid secret reference name");
                        Ok(Some(ConfigurationValue::Reference {
                            resource: self.secrets.clone(),
                            key: Arc::from(format!("secret:{name}")),
                            secret: true,
                        }))
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    fn environment(
        &self,
        name: &str,
        default: Option<serde_json::Value>,
    ) -> Result<ConfigurationValue> {
        anyhow::ensure!(
            valid_name(name),
            "invalid environment reference name `{name}`"
        );
        let key = Arc::from(format!("env:{name}"));
        let resource = self.environment.clone();
        Ok(match default {
            Some(default) => ConfigurationValue::Fallback {
                resource,
                key,
                default,
            },
            None => ConfigurationValue::Reference {
                resource,
                key,
                secret: false,
            },
        })
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '{' | '}' | ':'))
}
