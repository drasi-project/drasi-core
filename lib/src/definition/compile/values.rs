// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plugin settings as stored values: `${...}` references, the `$${` escape,
//! positions that name components or a producer's record namespace, and
//! nested definitions (3.10, 4.1 to 4.3).

use std::{cell::Cell, collections::BTreeMap, sync::Arc};

use drasi_contracts::{
    definition::{NestedKind, ReferenceTarget, NESTED_KEYWORD, REFERENCE_KEYWORD},
    ConfigurationPosition,
};
use serde_json::Value;

use super::super::error::Location;
use super::super::DefinitionIssue;
use crate::graph::{ComponentId, ConfigurationValue, ResourceId};

/// The words after `${` that start a placeholder. The loader substitutes
/// `param:` and `definition:`; the compiler stores the others as references.
const WORDS: [&str; 6] = ["env-json:", "env:", "secret-json:", "secret:", "param:", "definition:"];

/// The resource that resolves environment references.
pub(super) const CONFIGURATION_RESOURCE: &str = "configuration";

/// What a setting's references and names resolve against.
pub(super) struct Scope<'c> {
    /// Every declared component, by name.
    pub(super) components: &'c BTreeMap<String, ComponentId>,
    /// Every declared secret store's resource, by name.
    pub(super) secret_stores: &'c BTreeMap<String, ResourceId>,
    /// The secret store whose own settings these are, which cannot read
    /// from itself.
    pub(super) own_secret_store: Option<&'c str>,
    /// Fills a namespace position from `name` or `name.port`; `None` leaves
    /// the position as written, for a first description of the component.
    pub(super) namespaces: Option<&'c dyn Fn(&str) -> Result<String, String>>,
    /// Set when an environment reference needs the `configuration` entry.
    pub(super) uses_configuration: &'c Cell<bool>,
}

/// One string of a setting.
enum Text {
    /// Text without a reference, with any `$${` escape resolved.
    Literal(String),
    /// A reference that is the whole value.
    Reference { word: &'static str, body: String },
}

fn parse(text: &str) -> Result<Text, String> {
    let mut output = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(word) = WORDS.iter().find(|word| after.starts_with(**word)) else {
            output.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        };
        if rest[..start].ends_with('$') {
            output.push_str(&rest[..start - 1]);
            output.push_str("${");
            rest = after;
            continue;
        }
        let Some(end) = after.find('}') else {
            return Err(format!("unterminated reference in \"{text}\""));
        };
        if !output.is_empty() || start != 0 || end + 1 != after.len() {
            return Err(
                "a reference must be the whole value; a reference inside a longer string is not supported (write `$${` for a literal `${`)"
                    .into(),
            );
        }
        let body = after[word.len()..end].to_owned();
        return Ok(Text::Reference { word, body });
    }
    output.push_str(rest);
    Ok(Text::Literal(output))
}

/// Converts an authored setting into its stored value, collecting every
/// problem at its location.
pub(super) fn convert(
    value: &Value,
    position: &ConfigurationPosition<'_>,
    secret: bool,
    location: &Location,
    scope: &Scope<'_>,
    issues: &mut Vec<DefinitionIssue>,
) -> ConfigurationValue {
    if let Some(nested) = position
        .keyword(NESTED_KEYWORD)
        .and_then(|value| serde_json::from_value::<NestedKind>(value.clone()).ok())
    {
        if nested == NestedKind::Definition {
            // The instance it is for compiles it; only its structure is checked.
            for issue in drasi_contracts::definition::check_structure(value) {
                let inner = Location::of_pointer(value, &issue.pointer);
                let at = if inner.as_str().is_empty() {
                    location.clone()
                } else {
                    location.key(inner.as_str())
                };
                issues.push(DefinitionIssue::new(at.as_str(), issue.message));
            }
        }
        return ConfigurationValue::Literal(value.clone());
    }
    let target = position
        .keyword(REFERENCE_KEYWORD)
        .and_then(|value| serde_json::from_value::<ReferenceTarget>(value.clone()).ok());
    match (target, value) {
        (Some(ReferenceTarget::Component), Value::String(name)) => {
            return match scope.components.get(name) {
                Some(id) => ConfigurationValue::Literal(Value::String(id.to_string())),
                None => {
                    issues.push(DefinitionIssue::new(
                        location.as_str(),
                        format!("`{name}` names no component declared in this definition"),
                    ));
                    ConfigurationValue::Literal(value.clone())
                }
            };
        }
        (Some(ReferenceTarget::Namespace), Value::String(name)) => {
            return match scope.namespaces {
                None => ConfigurationValue::Literal(value.clone()),
                Some(resolve) => match resolve(name) {
                    Ok(namespace) => ConfigurationValue::Literal(Value::String(namespace)),
                    Err(message) => {
                        issues.push(DefinitionIssue::new(location.as_str(), message));
                        ConfigurationValue::Literal(value.clone())
                    }
                },
            };
        }
        _ => {}
    }
    match value {
        Value::String(text) => match parse(text) {
            Err(message) => {
                issues.push(DefinitionIssue::new(location.as_str(), message));
                ConfigurationValue::Literal(value.clone())
            }
            Ok(Text::Literal(text)) => {
                if secret {
                    issues.push(secret_literal(location));
                }
                ConfigurationValue::Literal(Value::String(text))
            }
            Ok(Text::Reference { word, body }) => match reference(word, &body, secret, scope) {
                Ok(reference) => reference,
                Err(message) => {
                    issues.push(DefinitionIssue::new(location.as_str(), message));
                    ConfigurationValue::Literal(value.clone())
                }
            },
        },
        Value::Object(members) => {
            if secret {
                issues.push(secret_literal(location));
            }
            let converted: BTreeMap<Arc<str>, ConfigurationValue> = members
                .iter()
                .map(|(name, member)| {
                    let position = position.member(name);
                    let secret = position.is_secret();
                    (
                        Arc::from(name.as_str()),
                        convert(
                            member,
                            &position,
                            secret,
                            &location.key(name),
                            scope,
                            issues,
                        ),
                    )
                })
                .collect();
            collapse_object(converted)
        }
        Value::Array(items) => {
            if secret {
                issues.push(secret_literal(location));
            }
            let position = position.item();
            let secret = position.is_secret();
            let converted: Vec<_> = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    convert(
                        item,
                        &position,
                        secret,
                        &location.index(index),
                        scope,
                        issues,
                    )
                })
                .collect();
            match converted
                .iter()
                .map(ConfigurationValue::literal)
                .collect::<Option<Vec<_>>>()
            {
                Some(items) => ConfigurationValue::Literal(Value::Array(items)),
                None => ConfigurationValue::Array(converted),
            }
        }
        _ => {
            if secret {
                issues.push(secret_literal(location));
            }
            ConfigurationValue::Literal(value.clone())
        }
    }
}

/// An object of stored values: a literal when nothing in it is a reference.
pub(super) fn collapse_object(
    members: BTreeMap<Arc<str>, ConfigurationValue>,
) -> ConfigurationValue {
    match members
        .iter()
        .map(|(name, value)| Some((name.to_string(), value.literal()?)))
        .collect::<Option<serde_json::Map<_, _>>>()
    {
        Some(object) => ConfigurationValue::Literal(Value::Object(object)),
        None => ConfigurationValue::Object(members),
    }
}

fn secret_literal(location: &Location) -> DefinitionIssue {
    DefinitionIssue::new(
        location.as_str(),
        "this setting is secret: write `${secret:NAME}` or `${env:NAME}`; a literal or a parameter is refused",
    )
}

/// The stored reference of `${<word><body>}`.
fn reference(
    word: &str,
    body: &str,
    secret: bool,
    scope: &Scope<'_>,
) -> Result<ConfigurationValue, String> {
    let valid = |name: &str| !name.is_empty() && !name.chars().any(char::is_control);
    match word {
        "env:" | "env-json:" => {
            let (name, default) = match body.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (body, None),
            };
            if !valid(name) {
                return Err(format!("`${{{word}{body}}}` names no environment variable"));
            }
            if default.is_some() && word == "env-json:" {
                return Err("only `${env:NAME:-default}` takes a default".into());
            }
            if default.is_some() && secret {
                return Err(
                    "a secret setting cannot take a reference with a default; write `${env:NAME}` or `${secret:NAME}`"
                        .into(),
                );
            }
            scope.uses_configuration.set(true);
            let resource =
                ResourceId::try_new(CONFIGURATION_RESOURCE).map_err(|error| error.to_string())?;
            let key: Arc<str> = Arc::from(format!("{word}{name}"));
            Ok(match default {
                Some(default) => ConfigurationValue::Fallback {
                    resource,
                    key,
                    default: Value::String(default.to_owned()),
                },
                None => ConfigurationValue::Reference {
                    resource,
                    key,
                    secret,
                },
            })
        }
        "secret:" | "secret-json:" => {
            let (store, name) = match body.split_once('/') {
                Some((store, name)) => (Some(store), name),
                None => (None, body),
            };
            if !valid(name) || store.is_some_and(|store| !valid(store)) {
                return Err(format!("`${{{word}{body}}}` names no secret"));
            }
            if body.contains(":-") {
                return Err("only `${env:NAME:-default}` takes a default".into());
            }
            let (store, resource) = match store {
                Some(store) => match scope.secret_stores.get_key_value(store) {
                    Some((store, resource)) => (store.as_str(), resource),
                    None => {
                        return Err(format!(
                            "secret store `{store}` is not declared under secretStores"
                        ))
                    }
                },
                None => {
                    let mut stores = scope.secret_stores.iter();
                    match (stores.next(), stores.next()) {
                        (None, _) => {
                            return Err(format!(
                                "`${{{word}{name}}}` needs a secret store, and the definition declares none"
                            ))
                        }
                        (Some((store, resource)), None) => (store.as_str(), resource),
                        (Some(_), Some(_)) => {
                            return Err(format!(
                                "`${{{word}{name}}}` is ambiguous: the definition declares several secret stores ({}); write `${{{word}<store>/{name}}}`",
                                scope
                                    .secret_stores
                                    .keys()
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ))
                        }
                    }
                }
            };
            if scope.own_secret_store == Some(store) {
                return Err(format!(
                    "secret store `{store}` cannot read a secret from itself"
                ));
            }
            Ok(ConfigurationValue::Reference {
                resource: resource.clone(),
                key: Arc::from(format!("{word}{name}")),
                secret: true,
            })
        }
        _ => Err(format!(
            "`${{{word}{body}}}` was not substituted when the document was loaded"
        )),
    }
}

/// Resolves the `$${` escape in a structural string, which takes no
/// reference.
pub(super) fn literal_text(text: &str) -> Result<String, String> {
    match parse(text)? {
        Text::Literal(text) => Ok(text),
        Text::Reference { .. } => Err(
            "references are allowed only inside a `config` block; this field is structural".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literal(text: &str) -> Option<String> {
        match parse(text) {
            Ok(Text::Literal(text)) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn a_reference_is_a_whole_value_and_the_escape_writes_a_literal() {
        assert!(matches!(
            parse("${env:HOST}"),
            Ok(Text::Reference { word: "env:", ref body }) if body == "HOST"
        ));
        assert_eq!(literal("$${env:HOST}").as_deref(), Some("${env:HOST}"));
        assert_eq!(
            literal("price ${{after.price}} $${x}").as_deref(),
            Some("price ${{after.price}} $${x}")
        );
        assert_eq!(
            literal("$${secret:A} and $$x").as_deref(),
            Some("${secret:A} and $$x")
        );
        assert!(parse("host=${env:HOST}").is_err());
        assert!(parse("${env:HOST").is_err());
    }
}
