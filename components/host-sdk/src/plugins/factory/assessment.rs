// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update assessment of configurations that hold references.
//!
//! A plugin plans an update from two literal configurations, but a stored
//! configuration may hold references that are resolved only when the
//! component is built. Assessment compares references, not resolved values:
//! the same reference at the same position on both sides becomes the same
//! placeholder, so the plugin sees that setting unchanged, and a different
//! reference becomes a different placeholder, so the plugin sees a change.

use std::{collections::BTreeMap, sync::Arc};

use drasi_lib::graph::{ConfigurationValue, ResourceId};
use drasi_plugin_sdk::config::{PublishedField, PublishedSchema, ValueType};
use serde_json::Value;

type Configuration = BTreeMap<Arc<str>, ConfigurationValue>;

/// The two configurations a plugin assesses, with each reference replaced by
/// its placeholder.
///
/// # Errors
///
/// Returns an error naming the setting when a reference differs between the
/// two sides at a setting that is not text: no placeholder of that type can
/// both pass the plugin's validation and show the change.
pub(super) fn assessment_configurations(
    schema: &PublishedSchema,
    current: &Configuration,
    proposed: &Configuration,
) -> anyhow::Result<(Value, Value)> {
    Ok((
        render_object(schema, current, proposed)?,
        render_object(schema, proposed, current)?,
    ))
}

/// Whether a stored configuration describes `resolved`: every literal is
/// equal, and every reference stands where `resolved` has a value.
pub(in crate::plugins) fn matches_resolved(stored: &Configuration, resolved: &Value) -> bool {
    let Some(resolved) = resolved.as_object() else {
        return false;
    };
    stored.len() == resolved.len()
        && stored.iter().all(|(name, value)| {
            resolved
                .get(name.as_ref())
                .is_some_and(|resolved| value_matches(value, resolved))
        })
}

fn value_matches(stored: &ConfigurationValue, resolved: &Value) -> bool {
    match stored {
        ConfigurationValue::Literal(value) => value == resolved,
        ConfigurationValue::Reference { .. } | ConfigurationValue::Fallback { .. } => true,
        ConfigurationValue::Object(members) => resolved.as_object().is_some_and(|resolved| {
            members.len() == resolved.len()
                && members.iter().all(|(name, value)| {
                    resolved
                        .get(name.as_ref())
                        .is_some_and(|resolved| value_matches(value, resolved))
                })
        }),
        ConfigurationValue::Array(items) => resolved.as_array().is_some_and(|resolved| {
            items.len() == resolved.len()
                && items
                    .iter()
                    .zip(resolved)
                    .all(|(item, resolved)| value_matches(item, resolved))
        }),
    }
}

fn render_object(
    schema: &PublishedSchema,
    side: &Configuration,
    other: &Configuration,
) -> anyhow::Result<Value> {
    side.iter()
        .map(|(name, value)| {
            let rendered = render(
                name,
                schema.fields.get(name.as_ref()),
                value,
                other.get(name).cloned(),
            )?;
            Ok((name.to_string(), rendered))
        })
        .collect::<anyhow::Result<serde_json::Map<_, _>>>()
        .map(Value::Object)
}

/// Renders `value` at `path`, where `other` is the value at the same position
/// on the other side of the update, if any.
fn render(
    path: &str,
    field: Option<&PublishedField>,
    value: &ConfigurationValue,
    other: Option<ConfigurationValue>,
) -> anyhow::Result<Value> {
    match value {
        ConfigurationValue::Literal(value) => Ok(value.clone()),
        ConfigurationValue::Reference { .. } | ConfigurationValue::Fallback { .. } => {
            placeholder(path, field, value, other.as_ref() == Some(value))
        }
        ConfigurationValue::Object(members) => members
            .iter()
            .map(|(name, member)| {
                let nested = field.and_then(|field| {
                    field
                        .properties
                        .as_ref()
                        .and_then(|properties| properties.fields.get(name.as_ref()))
                        .or(field.items.as_deref())
                });
                let rendered = render(
                    &format!("{path}.{name}"),
                    nested,
                    member,
                    other.as_ref().and_then(|other| member_of(other, name)),
                )?;
                Ok((name.to_string(), rendered))
            })
            .collect::<anyhow::Result<serde_json::Map<_, _>>>()
            .map(Value::Object),
        ConfigurationValue::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                render(
                    &format!("{path}[{index}]"),
                    field.and_then(|field| field.items.as_deref()),
                    item,
                    other.as_ref().and_then(|other| item_of(other, index)),
                )
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .map(Value::Array),
    }
}

fn member_of(value: &ConfigurationValue, name: &str) -> Option<ConfigurationValue> {
    match value {
        ConfigurationValue::Object(members) => members.get(name).cloned(),
        ConfigurationValue::Literal(Value::Object(members)) => {
            members.get(name).cloned().map(ConfigurationValue::Literal)
        }
        _ => None,
    }
}

fn item_of(value: &ConfigurationValue, index: usize) -> Option<ConfigurationValue> {
    match value {
        ConfigurationValue::Array(items) => items.get(index).cloned(),
        ConfigurationValue::Literal(Value::Array(items)) => {
            items.get(index).cloned().map(ConfigurationValue::Literal)
        }
        _ => None,
    }
}

/// The value a plugin assesses in place of a reference.
///
/// A reference that is unchanged on both sides takes the same value on both:
/// its default when it has one, else a value of the setting's type. Text
/// otherwise takes a marker unique to the reference, so a changed reference
/// shows as a change.
fn placeholder(
    path: &str,
    field: Option<&PublishedField>,
    reference: &ConfigurationValue,
    unchanged: bool,
) -> anyhow::Result<Value> {
    let value_type = field.map(|field| field.value_type);
    let (resource, key, default) = match reference {
        ConfigurationValue::Reference { resource, key, .. } => (resource, key, None),
        ConfigurationValue::Fallback {
            resource,
            key,
            default,
        } => (resource, key, Some(default)),
        _ => anyhow::bail!("`{path}` is not a reference"),
    };
    if unchanged {
        if let Some(default) = default {
            return Ok(coerce(default.clone(), value_type));
        }
    }
    let text = matches!(
        value_type,
        None | Some(ValueType::String | ValueType::Json | ValueType::ComponentName)
    );
    if text {
        return Ok(Value::String(marker(resource, key)));
    }
    anyhow::ensure!(
        unchanged,
        "`{path}`: a changed reference at a setting that is not text cannot be assessed; \
         update the component by replacing it"
    );
    Ok(match value_type {
        Some(ValueType::Boolean) => Value::Bool(false),
        Some(ValueType::Integer) => Value::from(0),
        Some(ValueType::Object) => Value::Object(serde_json::Map::new()),
        Some(ValueType::Array) => Value::Array(Vec::new()),
        _ => Value::String(marker(resource, key)),
    })
}

/// A printable text unique to the reference, so that a plugin's own checks of
/// a text setting (a header value, for example) accept it. A secret setting
/// never holds a literal, so the marker cannot equal one there.
fn marker(resource: &ResourceId, key: &str) -> String {
    let encoded: String = format!("{resource}\0{key}")
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("reference{encoded}")
}

/// A default written as text becomes the integer or boolean its setting
/// declares, as it does when the component is built.
fn coerce(value: Value, value_type: Option<ValueType>) -> Value {
    let Value::String(text) = &value else {
        return value;
    };
    let parsed = match value_type {
        Some(ValueType::Integer) => text
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .or_else(|_| text.trim().parse::<u64>().map(Value::from))
            .ok(),
        Some(ValueType::Boolean) => text.trim().parse::<bool>().ok().map(Value::Bool),
        _ => None,
    };
    parsed.unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn secret(key: &str) -> ConfigurationValue {
        ConfigurationValue::Reference {
            resource: ResourceId::try_new("secrets").unwrap(),
            key: key.into(),
            secret: true,
        }
    }

    fn environment(key: &str, default: Option<Value>) -> ConfigurationValue {
        let resource = ResourceId::try_new("environment").unwrap();
        match default {
            Some(default) => ConfigurationValue::Fallback {
                resource,
                key: key.into(),
                default,
            },
            None => ConfigurationValue::Reference {
                resource,
                key: key.into(),
                secret: false,
            },
        }
    }

    fn literal(value: Value) -> ConfigurationValue {
        ConfigurationValue::Literal(value)
    }

    fn schema() -> PublishedSchema {
        let mut nested = PublishedSchema::from_fields([("password", ValueType::String, false)]);
        nested.fields.get_mut("password").unwrap().secret = true;
        let mut schema = PublishedSchema::from_fields([
            ("token", ValueType::String, false),
            ("port", ValueType::Integer, false),
            ("enabled", ValueType::Boolean, false),
            ("login", ValueType::Object, false),
        ]);
        schema.fields.get_mut("token").unwrap().secret = true;
        schema.fields.get_mut("login").unwrap().properties = Some(Box::new(nested));
        schema
    }

    fn configuration(entries: &[(&str, ConfigurationValue)]) -> Configuration {
        entries
            .iter()
            .map(|(name, value)| (Arc::from(*name), value.clone()))
            .collect()
    }

    #[test]
    fn an_unchanged_reference_is_the_same_value_on_both_sides() -> anyhow::Result<()> {
        let current = configuration(&[
            ("token", secret("TOKEN")),
            ("port", environment("PORT", Some(json!("5432")))),
            ("enabled", environment("ENABLED", None)),
            (
                "login",
                ConfigurationValue::Object(BTreeMap::from([(
                    Arc::from("password"),
                    secret("PASSWORD"),
                )])),
            ),
        ]);
        let (left, right) = assessment_configurations(&schema(), &current, &current)?;
        assert_eq!(left, right);
        assert_eq!(left["port"], json!(5432));
        assert_eq!(left["enabled"], json!(false));
        assert!(left["token"].as_str().unwrap().starts_with("reference"));
        assert_ne!(left["token"], left["login"]["password"]);
        Ok(())
    }

    #[test]
    fn a_changed_text_reference_shows_as_a_change() -> anyhow::Result<()> {
        let current = configuration(&[("token", secret("OLD")), ("port", literal(json!(1)))]);
        let proposed = configuration(&[("token", secret("NEW")), ("port", literal(json!(1)))]);
        let (left, right) = assessment_configurations(&schema(), &current, &proposed)?;
        assert_ne!(left["token"], right["token"]);
        assert_eq!(left["port"], right["port"]);
        // A literal replaced by a reference is a change too.
        let literal_token = configuration(&[("token", literal(json!("abc")))]);
        let reference_token = configuration(&[("token", secret("TOKEN"))]);
        let (left, right) = assessment_configurations(&schema(), &literal_token, &reference_token)?;
        assert_ne!(left["token"], right["token"]);
        Ok(())
    }

    #[test]
    fn a_changed_reference_at_a_setting_that_is_not_text_is_refused_by_name() {
        let current = configuration(&[("port", environment("PORT", Some(json!(1))))]);
        let proposed = configuration(&[("port", environment("OTHER_PORT", Some(json!(1))))]);
        let error = assessment_configurations(&schema(), &current, &proposed).unwrap_err();
        assert!(error.to_string().starts_with("`port`:"), "{error}");
        let literal_port = configuration(&[("port", literal(json!(1)))]);
        let error = assessment_configurations(&schema(), &literal_port, &current).unwrap_err();
        assert!(error.to_string().starts_with("`port`:"), "{error}");
    }

    #[test]
    fn a_resolved_configuration_matches_its_stored_references() {
        let stored = configuration(&[
            ("token", secret("TOKEN")),
            ("port", literal(json!(5432))),
            (
                "login",
                ConfigurationValue::Object(BTreeMap::from([(
                    Arc::from("password"),
                    secret("PASSWORD"),
                )])),
            ),
        ]);
        let resolved = json!({"token": "t", "port": 5432, "login": {"password": "p"}});
        assert!(matches_resolved(&stored, &resolved));
        assert!(!matches_resolved(
            &stored,
            &json!({"token": "t", "port": 1, "login": {"password": "p"}})
        ));
        assert!(!matches_resolved(
            &stored,
            &json!({"token": "t", "port": 5432})
        ));
        assert!(!matches_resolved(
            &stored,
            &json!({"token": "t", "port": 5432, "login": {"password": "p"}, "extra": 1})
        ));
    }
}
