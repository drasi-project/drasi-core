// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Matching a stored configuration, which may hold references resolved only
//! when the component is built, with the resolved configuration a live
//! object was built from.

use std::{collections::BTreeMap, sync::Arc};

use drasi_lib::graph::ConfigurationValue;
use serde_json::Value;

type Configuration = BTreeMap<Arc<str>, ConfigurationValue>;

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

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_lib::graph::ResourceId;
    use serde_json::json;

    fn secret(key: &str) -> ConfigurationValue {
        ConfigurationValue::Reference {
            resource: ResourceId::try_new("secrets").unwrap(),
            key: key.into(),
            secret: true,
        }
    }

    fn literal(value: Value) -> ConfigurationValue {
        ConfigurationValue::Literal(value)
    }

    fn configuration(entries: &[(&str, ConfigurationValue)]) -> Configuration {
        entries
            .iter()
            .map(|(name, value)| (Arc::from(*name), value.clone()))
            .collect()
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
