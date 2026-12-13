// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The schema of a definition for one host (8.3): the format's schema with
//! the `config` schema of every registered kind.

use std::collections::BTreeMap;

use drasi_contracts::definition::{
    graph_definition_schema, step_entry_schema, NestedKind, ReferenceTarget, DERIVED_KEYWORD,
    NESTED_KEYWORD, REFERENCE_KEYWORD,
};
use serde_json::{json, Map, Value};

use super::compile::{derived_setting, INTERNAL_KINDS};
use super::{ProviderRegistry, ProviderSection};
use crate::graph::{ConfigurationSchema, FactoryRegistry};

/// The definition of a step entry in the composed schema.
const STEP_ENTRY: &str = "StepEntry";

/// The JSON Schema of a graph definition whose kinds are those `factories`
/// and `providers` register.
///
/// Each registered kind adds one `if kind / then config` branch to the
/// entries of its section: components, steps (the kinds that can take part
/// in a transaction), stores, secret stores and identity providers. A kind
/// registered in several versions has one branch, whose `config` is any of
/// the versions' schemas. In a plugin's `config` schema the derived settings
/// are removed, a position that names a component or a producer's records
/// is a name (`name` or `name.port`), and a nested position is a list of
/// steps or a whole definition. The internal kinds DrasiLib generates have
/// no branch: a definition never names one.
pub fn definition_schema(factories: &FactoryRegistry, providers: &ProviderRegistry) -> Value {
    let mut schema = graph_definition_schema();
    let mut components: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut steps: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (identity, factory) in factories.implementations() {
        if INTERNAL_KINDS.contains(&identity.name.as_ref())
            || crate::application::kinds::is_application(identity)
        {
            continue;
        }
        let config = config_schema(&factory.descriptor().configuration);
        if factory.transactional_step() {
            steps
                .entry(identity.name.to_string())
                .or_default()
                .push(config.clone());
        }
        components
            .entry(identity.name.to_string())
            .or_default()
            .push(config);
    }
    let mut sections: BTreeMap<&str, BTreeMap<String, Vec<Value>>> = BTreeMap::new();
    for descriptor in providers.descriptors() {
        let definition = match descriptor.section {
            ProviderSection::Storage => "StoreEntry",
            ProviderSection::SecretStores => "SecretStoreEntry",
            ProviderSection::IdentityProviders => "IdentityProviderEntry",
        };
        sections
            .entry(definition)
            .or_default()
            .entry(descriptor.implementation.name.to_string())
            .or_default()
            .push(config_schema(&descriptor.configuration));
    }
    let Some(Value::Object(definitions)) = schema.get_mut("definitions") else {
        return schema;
    };
    let mut step = step_entry_schema();
    branch(&mut step, steps);
    definitions.insert(STEP_ENTRY.into(), step);
    if let Some(entry) = definitions.get_mut("ComponentEntry") {
        branch(entry, components);
    }
    for (definition, kinds) in sections {
        if let Some(entry) = definitions.get_mut(definition) {
            branch(entry, kinds);
        }
    }
    schema
}

/// Adds to the schema of an entry one branch per kind that gives its
/// `config` the kind's schema.
fn branch(entry: &mut Value, kinds: BTreeMap<String, Vec<Value>>) {
    let Value::Object(entry) = entry else {
        return;
    };
    let branches: Vec<Value> = kinds
        .into_iter()
        .map(|(kind, mut versions)| {
            let config = if versions.len() == 1 {
                versions.remove(0)
            } else {
                json!({"anyOf": versions})
            };
            json!({
                "if": {"properties": {"kind": {"const": kind}}, "required": ["kind"]},
                "then": {"properties": {"config": config}},
            })
        })
        .collect();
    if branches.is_empty() {
        return;
    }
    match entry.get_mut("allOf") {
        Some(Value::Array(all)) => all.extend(branches),
        _ => {
            entry.insert("allOf".into(), Value::Array(branches));
        }
    }
}

/// A plugin's `config` schema as an author writes it.
fn config_schema(configuration: &ConfigurationSchema) -> Value {
    let mut schema = configuration.json_schema();
    let derived: Vec<String> = configuration
        .fields
        .iter()
        .filter(|(_, field)| derived_setting(field).is_some())
        .map(|(name, _)| name.to_string())
        .collect();
    if let Some(Value::Object(properties)) = schema.get_mut("properties") {
        for name in &derived {
            properties.remove(name);
        }
    }
    if let Some(Value::Array(required)) = schema.get_mut("required") {
        required.retain(|name| {
            !name
                .as_str()
                .is_some_and(|name| derived.iter().any(|each| each == name))
        });
    }
    authored(&mut schema);
    schema
}

/// Types the positions a definition writes differently from the stored
/// configuration: names where components are named, and the format's own
/// types at nested positions.
fn authored(schema: &mut Value) {
    let Value::Object(members) = schema else {
        return;
    };
    let description = members.get("description").cloned();
    let typed = |mut replacement: Map<String, Value>| {
        if let Some(description) = &description {
            replacement.insert("description".into(), description.clone());
        }
        Value::Object(replacement)
    };
    match members
        .get(NESTED_KEYWORD)
        .and_then(|kind| serde_json::from_value::<NestedKind>(kind.clone()).ok())
    {
        Some(NestedKind::Steps) => {
            let mut replacement = object(json!({
                "type": "array",
                "minItems": 1,
                "items": {"$ref": format!("#/definitions/{STEP_ENTRY}")},
            }));
            replacement.insert(NESTED_KEYWORD.into(), NestedKind::Steps.as_str().into());
            *schema = typed(replacement);
            return;
        }
        Some(NestedKind::Definition) => {
            let mut replacement = object(json!({"$ref": "#"}));
            replacement.insert(
                NESTED_KEYWORD.into(),
                NestedKind::Definition.as_str().into(),
            );
            *schema = typed(replacement);
            return;
        }
        None => {}
    }
    if let Some(target) = members
        .get(REFERENCE_KEYWORD)
        .and_then(|target| serde_json::from_value::<ReferenceTarget>(target.clone()).ok())
    {
        let what = match target {
            ReferenceTarget::Component => "The name of a component declared in the definition.",
            ReferenceTarget::Namespace => {
                "A component's name, or `name.port`: the namespace of that output's records."
            }
        };
        let mut replacement = object(json!({"type": "string", "minLength": 1}));
        replacement.insert(REFERENCE_KEYWORD.into(), target.as_str().into());
        replacement.insert(
            "description".into(),
            description.clone().unwrap_or_else(|| Value::from(what)),
        );
        *schema = Value::Object(replacement);
        return;
    }
    members.remove(DERIVED_KEYWORD);
    for (key, child) in members.iter_mut() {
        match key.as_str() {
            "properties" | "patternProperties" | "definitions" | "$defs" => {
                if let Value::Object(children) = child {
                    for each in children.values_mut() {
                        authored(each);
                    }
                }
            }
            "items" | "additionalProperties" | "not" | "if" | "then" | "else" | "contains" => {
                authored(child)
            }
            "allOf" | "anyOf" | "oneOf" => {
                if let Value::Array(children) = child {
                    for each in children {
                        authored(each);
                    }
                }
            }
            _ => {}
        }
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(members) => members,
        _ => Map::new(),
    }
}
