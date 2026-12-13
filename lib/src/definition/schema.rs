// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The schema of a definition for one host (8.3): the format's schema with
//! the `config` schema of every registered kind.

use std::collections::BTreeMap;

use drasi_contracts::definition::{
    graph_definition_schema, step_entry_schema, NestedKind, ReferenceTarget, DERIVED_KEYWORD,
    NESTED_KEYWORD, REFERENCE_KEYWORD, REFERENCE_PATTERN, WHOLE_ONLY_REFERENCE_PATTERN,
};
use serde_json::{json, Map, Value};

use super::compile::{derived_setting, INTERNAL_KINDS};
use super::{ProviderRegistry, ProviderSection};
use crate::graph::{ConfigurationSchema, FactoryRegistry, PORT_FORMATS_KEY};

/// The definition of a step entry in the composed schema.
const STEP_ENTRY: &str = "StepEntry";

/// The JSON Schema of a graph definition whose kinds are those `factories`
/// and `providers` register.
///
/// Each registered kind adds one `if kind / then config` branch to the
/// entries of its section: components, steps (the kinds that can take part
/// in a transaction), stores, secret stores and identity providers. A kind
/// registered in several versions has one branch, whose `config` is any of
/// the versions' schemas. A plugin's `config` schema is the one it publishes
/// (descriptions, defaults, items and every other detail), with its derived
/// settings removed; a position that names a component or a producer's
/// records is a name (`name` or `name.port`), a nested position is a list of
/// steps, and every other value position takes a reference (3.10) as
/// `if <reference> then <reference text> else <value>`, the form the
/// format's own settings use. Outside `config`, text that is not such a
/// setting (a name, a kind, a connection, a description) refuses a
/// reference, as the compiler does. The internal kinds DrasiLib generates
/// have no branch: a definition never names one.
pub fn definition_schema(factories: &FactoryRegistry, providers: &ProviderRegistry) -> Value {
    let mut schema = graph_definition_schema();
    literal_text(&mut schema);
    let mut components: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut steps: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (identity, factory) in factories.implementations() {
        if INTERNAL_KINDS.contains(&identity.name.as_ref())
            || crate::application::kinds::is_application(identity)
        {
            continue;
        }
        let config = config_schema(
            factory.configuration_json_schema(),
            &factory.descriptor().configuration,
            factory.port_formats().map(|_| PORT_FORMATS_KEY),
        );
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
            .push(config_schema(
                descriptor
                    .json_schema
                    .clone()
                    .unwrap_or_else(|| descriptor.configuration.json_schema()),
                &descriptor.configuration,
                None,
            ));
    }
    let Some(Value::Object(definitions)) = schema.get_mut("definitions") else {
        return schema;
    };
    let mut step = step_entry_schema();
    literal_text(&mut step);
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

/// Takes in the format's settings outside `config` only the references the
/// compiler takes there: `${env:...}` or `${param:...}` as the whole value,
/// and parameters inside a longer string in a text setting. Refuses a
/// reference in the format's other text, the graph's shape, which a
/// reference could rename or rewire at a start (3.10). `config` blocks have
/// no schema here. The format's own schema leaves these refusals to the
/// compiler, which names each one.
fn literal_text(schema: &mut Value) {
    let Value::Object(members) = schema else {
        return;
    };
    if members
        .get("if")
        .and_then(|condition| condition.get("pattern"))
        .is_some_and(|pattern| pattern == REFERENCE_PATTERN)
    {
        let text = members
            .get("else")
            .and_then(|value| value.get("type"))
            .is_some_and(|kind| kind == "string");
        let reference = if text {
            json!({
                "type": "string",
                "anyOf": [
                    {"pattern": WHOLE_SETTING_REFERENCE},
                    {"not": {"pattern": WHOLE_ONLY_REFERENCE_PATTERN}},
                ],
            })
        } else {
            json!({"type": "string", "pattern": WHOLE_SETTING_REFERENCE})
        };
        members.insert("then".into(), reference);
        return;
    }
    let text = match members.get("type") {
        Some(Value::String(kind)) => kind == "string",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "string"),
        _ => false,
    };
    if text && !members.contains_key("not") {
        members.insert("not".into(), json!({"pattern": REFERENCE_PATTERN}));
    }
    if members
        .get("additionalProperties")
        .is_some_and(Value::is_object)
        && !members.contains_key("propertyNames")
    {
        members.insert(
            "propertyNames".into(),
            json!({"not": {"pattern": REFERENCE_PATTERN}}),
        );
    }
    for (key, child) in members.iter_mut() {
        match (key.as_str(), child) {
            ("properties" | "definitions", Value::Object(children)) => {
                children.values_mut().for_each(literal_text)
            }
            ("allOf" | "anyOf" | "oneOf", Value::Array(children)) => {
                children.iter_mut().for_each(literal_text)
            }
            ("items" | "additionalProperties" | "then" | "else", child) => literal_text(child),
            _ => {}
        }
    }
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

/// A plugin's `config` schema as an author writes it: the schema the
/// plugin publishes, without its derived settings, with names at the
/// positions that name components and the format's types at nested
/// positions. Every other value position takes a reference (3.10), except
/// within `literal`, the setting a component's ports derive from.
fn config_schema(
    mut schema: Value,
    configuration: &ConfigurationSchema,
    literal: Option<&str>,
) -> Value {
    let derived: Vec<String> = configuration
        .fields
        .iter()
        .filter(|(_, field)| derived_setting(field).is_some())
        .map(|(name, _)| name.to_string())
        .collect();
    if let Value::Object(members) = &mut schema {
        without(members, &derived);
        inner(members, true, literal);
    }
    schema
}

/// A whole environment or parameter reference: what a setting outside
/// `config` takes.
const WHOLE_SETTING_REFERENCE: &str = r"^\$\{(env|param):[^}]+\}$";

/// A whole environment, secret or parameter reference.
const WHOLE_REFERENCE: &str = r"^\$\{(env|env-json|secret|secret-json|param):[^}]+\}$";

/// A whole secret or environment reference: what a secret setting takes.
const SECRET_REFERENCE: &str = r"^\$\{(env|env-json|secret|secret-json):[^}]+\}$";

/// The keywords that describe a position rather than constrain its value,
/// which stay beside the choice between a reference and a value.
fn annotation(key: &str) -> bool {
    matches!(
        key,
        "description" | "title" | "default" | "examples" | "deprecated" | "readOnly" | "writeOnly"
    ) || key.starts_with("x-")
}

/// The value of `keyword` at a position: its own, or one a schema in its
/// `allOf` carries (where a plugin's constraint is published).
fn marker<'v>(members: &'v Map<String, Value>, keyword: &str) -> Option<&'v Value> {
    members.get(keyword).or_else(|| {
        members
            .get("allOf")?
            .as_array()?
            .iter()
            .find_map(|schema| schema.get(keyword))
    })
}

/// Removes the derived settings among `members`' properties: those
/// `derived` names and those the schema marks.
fn without(members: &mut Map<String, Value>, derived: &[String]) {
    let mut removed: Vec<String> = derived.to_vec();
    if let Some(Value::Object(properties)) = members.get_mut("properties") {
        removed.extend(
            properties
                .iter()
                .filter(|(_, property)| {
                    property
                        .as_object()
                        .is_some_and(|property| marker(property, DERIVED_KEYWORD).is_some())
                })
                .map(|(name, _)| name.clone()),
        );
        properties.retain(|name, _| !removed.contains(name));
    }
    if let Some(Value::Array(required)) = members.get_mut("required") {
        required.retain(|name| {
            name.as_str()
                .is_none_or(|name| !removed.iter().any(|each| each == name))
        });
    }
}

/// Types one value position as an author writes it. With `references`, the
/// position takes a reference instead of its value: a secret setting only a
/// whole secret or environment reference, a text setting also parameters
/// inside a longer string, any other setting a whole reference.
fn authored(schema: &mut Value, references: bool) {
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
    if let Some(NestedKind::Steps) = marker(members, NESTED_KEYWORD)
        .and_then(|kind| serde_json::from_value::<NestedKind>(kind.clone()).ok())
    {
        let mut replacement = object(json!({
            "type": "array",
            "minItems": 1,
            "items": {"$ref": format!("#/definitions/{STEP_ENTRY}")},
        }));
        replacement.insert(NESTED_KEYWORD.into(), NestedKind::Steps.as_str().into());
        *schema = typed(replacement);
        return;
    }
    if let Some(target) = marker(members, REFERENCE_KEYWORD)
        .and_then(|target| serde_json::from_value::<ReferenceTarget>(target.clone()).ok())
    {
        let what = match target {
            ReferenceTarget::Component => "The name of a component declared in the definition.",
            ReferenceTarget::Namespace => {
                "A component's name, or `name.port`: the namespace of that output's records."
            }
        };
        let mut replacement = object(json!({
            "type": "string",
            "minLength": 1,
            "not": {"pattern": REFERENCE_PATTERN},
        }));
        replacement.insert(REFERENCE_KEYWORD.into(), target.as_str().into());
        replacement.insert(
            "description".into(),
            description.clone().unwrap_or_else(|| Value::from(what)),
        );
        *schema = Value::Object(replacement);
        return;
    }
    members.remove(DERIVED_KEYWORD);
    inner(members, references, None);
    if !references {
        return;
    }
    let secret = marker(members, "writeOnly") == Some(&Value::Bool(true));
    let reference = if secret {
        json!({"type": "string", "pattern": SECRET_REFERENCE, "not": {"pattern": ":-"}})
    } else if admits_text(members) {
        json!({
            "type": "string",
            "anyOf": [
                {"pattern": WHOLE_REFERENCE},
                {"not": {"pattern": WHOLE_ONLY_REFERENCE_PATTERN}},
            ],
        })
    } else {
        json!({"type": "string", "pattern": WHOLE_REFERENCE})
    };
    let (mut kept, value): (Map<String, Value>, Map<String, Value>) = std::mem::take(members)
        .into_iter()
        .partition(|(key, _)| annotation(key));
    if secret {
        kept.extend(object(reference));
    } else {
        kept.insert(
            "if".into(),
            json!({"type": "string", "pattern": REFERENCE_PATTERN}),
        );
        kept.insert("then".into(), reference);
        kept.insert("else".into(), Value::Object(value));
    }
    *members = kept;
}

/// Types the positions inside a schema: the values of its members and
/// items, also inside the schemas that apply to the same value. A condition
/// (`if`) and a negation (`not`) are left as written, so that a reference,
/// whose value is not known, neither meets a condition nor is refused by
/// one. `literal` names a member that takes no reference.
fn inner(members: &mut Map<String, Value>, references: bool, literal: Option<&str>) {
    without(members, &[]);
    for (key, child) in members.iter_mut() {
        match (key.as_str(), child) {
            ("properties", Value::Object(children)) => {
                for (name, each) in children.iter_mut() {
                    authored(each, references && literal != Some(name.as_str()));
                }
            }
            ("patternProperties", Value::Object(children)) => {
                for each in children.values_mut() {
                    authored(each, references);
                }
            }
            ("items", Value::Array(items)) => {
                for each in items {
                    authored(each, references);
                }
            }
            ("items" | "additionalProperties" | "additionalItems" | "contains", child) => {
                authored(child, references)
            }
            ("allOf" | "anyOf" | "oneOf", Value::Array(schemas)) => {
                for schema in schemas {
                    if let Value::Object(schema) = schema {
                        inner(schema, references, None);
                    }
                }
            }
            ("then" | "else", Value::Object(schema)) => inner(schema, references, None),
            _ => {}
        }
    }
}

/// Whether a string can be the value at a position: its type, and the type
/// of every schema in its `allOf`, admits a string or is not given.
fn admits_text(members: &Map<String, Value>) -> bool {
    let admits = |schema: &Map<String, Value>| match schema.get("type") {
        None => true,
        Some(Value::String(kind)) => kind == "string",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "string"),
        Some(_) => false,
    };
    admits(members)
        && members
            .get("allOf")
            .and_then(Value::as_array)
            .is_none_or(|all| all.iter().filter_map(Value::as_object).all(admits))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(members) => members,
        _ => Map::new(),
    }
}
