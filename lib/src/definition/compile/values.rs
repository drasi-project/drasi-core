// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plugin settings as stored values: `${...}` references and the `$${`
//! escape (3.10, 3.11, 4.1 to 4.3). A setting an author
//! writes never names a component: a schema keyword that marks one as a
//! component's name has no effect on it, and the value is stored as written.
//!
//! An environment or secret reference is stored as a reference and resolved
//! when the component is built; the plugin's schema also checks the value an
//! environment reference outside a secret setting has when the definition
//! is compiled ([`with_environment`]). A parameter reference, as the whole value or
//! inside a longer string, is resolved now; its site is recorded so that
//! each start resolves it again.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    sync::Arc,
};

use drasi_contracts::{definition::ResourceRole, ConfigurationPosition};
use serde_json::Value;

use super::super::error::Location;
use super::super::DefinitionIssue;
use crate::graph::{ConfigurationValue, ResourceId};
use crate::management::references::{self, Piece, Run};

/// The resource that resolves environment references.
pub(crate) const CONFIGURATION_RESOURCE: &str = "configuration";

/// What a setting's references resolve against.
pub(super) struct Scope<'c> {
    /// Every declared secret store's resource, by name.
    pub(super) secret_stores: &'c BTreeMap<String, ResourceId>,
    /// The hosts whose prefix a store this compile does not see may begin
    /// with: a reference never waits for one of a host's stores (4.7).
    pub(super) host_owners: &'c std::collections::BTreeSet<String>,
    /// The secret store whose own settings these are, which may reference
    /// only the environment: the Host builds a secret store before any other
    /// secret store can resolve its settings.
    pub(super) own_secret_store: Option<&'c str>,
    /// Set when an environment reference needs the `configuration` entry.
    pub(super) uses_configuration: &'c Cell<bool>,
    /// The values parameter references resolve against.
    pub(super) run: Run<'c>,
    /// The parameter references resolved so far.
    pub(super) sites: &'c RefCell<Vec<ConfigSite>>,
}

/// A parameter reference in a `config` block: the JSON pointer of its
/// position, the field it was written in and the expression as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConfigSite {
    pub(super) pointer: String,
    pub(super) field: String,
    pub(super) expression: String,
    pub(super) json_type: Option<String>,
}

/// A position in a `config` block: its schema, its place in the document
/// and its JSON pointer in the block.
pub(super) struct At<'p> {
    position: ConfigurationPosition<'p>,
    location: Location,
    pointer: String,
    json_type: Option<&'static str>,
}

impl<'p> At<'p> {
    pub(super) fn new(
        position: &ConfigurationPosition<'p>,
        location: &Location,
        pointer: &str,
    ) -> Self {
        Self {
            position: position.clone(),
            location: location.clone(),
            pointer: pointer.to_owned(),
            json_type: None,
        }
    }

    /// The JSON type of a top-level field, which its declaration gives.
    pub(super) fn with_type(mut self, json_type: Option<&'static str>) -> Self {
        self.json_type = json_type;
        self
    }

    fn member(&self, name: &str) -> Self {
        Self {
            position: self.position.member(name),
            location: self.location.key(name),
            pointer: format!("{}/{}", self.pointer, references::escape(name)),
            json_type: None,
        }
    }

    fn item(&self, position: &ConfigurationPosition<'p>, index: usize) -> Self {
        Self {
            position: position.clone(),
            location: self.location.index(index),
            pointer: format!("{}/{index}", self.pointer),
            json_type: None,
        }
    }

    fn json_type(&self) -> Option<&str> {
        self.json_type.or_else(|| self.position.json_type())
    }
}

/// Converts an authored setting into its stored value, collecting every
/// problem at its location.
pub(super) fn convert(
    value: &Value,
    at: &At<'_>,
    secret: bool,
    scope: &Scope<'_>,
    issues: &mut Vec<DefinitionIssue>,
) -> ConfigurationValue {
    let location = &at.location;
    let position = &at.position;
    match value {
        Value::String(text) => string(text, at, secret, scope, issues),
        Value::Object(members) => {
            if secret {
                issues.push(secret_literal(location));
            }
            let converted: BTreeMap<Arc<str>, ConfigurationValue> = members
                .iter()
                .map(|(name, member)| {
                    let at = at.member(name);
                    let secret = at.position.is_secret();
                    (
                        Arc::from(name.as_str()),
                        convert(member, &at, secret, scope, issues),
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
                    convert(item, &at.item(&position, index), secret, scope, issues)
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

/// One string of a setting.
fn string(
    text: &str,
    at: &At<'_>,
    secret: bool,
    scope: &Scope<'_>,
    issues: &mut Vec<DefinitionIssue>,
) -> ConfigurationValue {
    let location = &at.location;
    let literal = || ConfigurationValue::Literal(Value::String(text.to_owned()));
    let pieces = match references::scan(text) {
        Ok(pieces) => pieces,
        Err(message) => {
            issues.push(DefinitionIssue::new(location.as_str(), message));
            return literal();
        }
    };
    let words: Vec<&str> = pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Reference { word, .. } => Some(*word),
            _ => None,
        })
        .collect();
    if words.is_empty() {
        if secret {
            issues.push(secret_literal(location));
        }
        let mut output = String::new();
        for piece in &pieces {
            match piece {
                Piece::Text(text) => output.push_str(text),
                Piece::Escape => output.push_str("${"),
                Piece::Reference { .. } => {}
            }
        }
        return ConfigurationValue::Literal(Value::String(output));
    }
    if words.iter().all(|word| *word == "param:") {
        if secret {
            issues.push(DefinitionIssue::new(
                location.as_str(),
                "a parameter cannot fill a secret setting; write `${secret:NAME}` or `${env:NAME}`",
            ));
            return literal();
        }
        let resolved = match references::evaluate(text, &scope.run) {
            Ok(value) => value,
            Err(message) => {
                issues.push(DefinitionIssue::new(
                    location.as_str(),
                    format!("`{text}`: {message}"),
                ));
                return literal();
            }
        };
        let whole = pieces.len() == 1;
        let json_type = if whole { at.json_type() } else { None };
        scope.sites.borrow_mut().push(ConfigSite {
            pointer: at.pointer.clone(),
            field: location.as_str().to_owned(),
            expression: text.to_owned(),
            json_type: json_type.map(str::to_owned),
        });
        return ConfigurationValue::Literal(references::coerce(resolved, json_type));
    }
    match pieces.as_slice() {
        [Piece::Reference { word, body }] => match reference(word, body, secret, scope) {
            Ok(reference) => reference,
            Err(message) => {
                issues.push(DefinitionIssue::new(location.as_str(), message));
                literal()
            }
        },
        _ => {
            issues.push(DefinitionIssue::new(
                location.as_str(),
                "a reference inside a longer string is allowed only for a parameter; write `${env:NAME}` or `${secret:NAME}` as the whole value, or `$${` for a literal `${`",
            ));
            literal()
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
            if let Some(own) = scope.own_secret_store {
                return Err(format!(
                    "secret store `{own}` may reference only the environment in its own \
                     settings (`${{env:NAME}}` or `${{env-json:NAME}}`), not a secret"
                ));
            }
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
            // A store that no entry declares is bound by its name's ID, and
            // a reference to the scope's store while none is declared by the
            // scope's reserved ID: the component waits until a request
            // declares it (`graph_topology.qnt`, T2).
            let resource = match store {
                Some(store) => match scope.secret_stores.get(store) {
                    Some(resource) => resource.clone(),
                    None => {
                        if let Some(owner) = scope
                            .host_owners
                            .iter()
                            .find(|owner| store.starts_with(&super::host_prefix(owner)))
                        {
                            return Err(format!(
                                "this reference requires secret store `{store}` [R3]; names \
                                 beginning with `{}` are reserved for host `{owner}`: name a \
                                 secret store of this definition",
                                super::host_prefix(owner)
                            ));
                        }
                        crate::management::provider_resource(ResourceRole::SecretStore, store)
                            .ok_or_else(|| format!("`${{{word}{body}}}` names no secret store"))?
                    }
                },
                None => {
                    let mut stores = scope.secret_stores.iter();
                    match (stores.next(), stores.next()) {
                        (None, _) => crate::management::scope_resource(ResourceRole::SecretStore)
                            .ok_or_else(|| format!("`${{{word}{body}}}` names no secret store"))?,
                        (Some((_, resource)), None) => resource.clone(),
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
            Ok(ConfigurationValue::Reference {
                resource,
                key: Arc::from(format!("{word}{name}")),
                secret: true,
            })
        }
        _ => Err(format!(
            "`${{{word}{body}}}` is filled only when a definition is read from a file"
        )),
    }
}

/// A reference in a setting, with the place of the setting below `config`, such as
/// `joins[0].id`, and the reference as written.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedReference {
    pub(crate) place: String,
    pub(crate) expression: String,
}

/// Returns whether one of two places in the settings is the other, or in it.
pub(crate) fn touches(one: &str, other: &str) -> bool {
    let inside = |inner: &str, outer: &str| {
        let rest = inner.strip_prefix(outer);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
    };
    inside(one, other) || inside(other, one)
}

/// `message`, the refusal of the setting at `place`, with the references that gave the
/// setting its value. A refusal of the settings as a whole names every reference.
pub(crate) fn naming_references(
    message: String,
    place: Option<&str>,
    references: &[ResolvedReference],
) -> String {
    let named = references
        .iter()
        .filter(|reference| place.is_none_or(|place| touches(&reference.place, place)));
    let named: Vec<_> = named
        .map(|reference| reference.expression.as_str())
        .collect();
    if named.is_empty() {
        message
    } else {
        format!("with {} as resolved now: {message}", named.join(", "))
    }
}

/// A reference to the environment that gives no value now, with why.
pub(crate) struct MissingValue {
    /// The place of the setting below `config`.
    pub(crate) place: String,
    pub(crate) expression: String,
    /// Why, for a person: "the environment variable PGPORT is not set".
    pub(crate) why: String,
    /// Whether the setting is a secret.
    pub(crate) secret: bool,
}

/// A component's configuration as a component type's own check sees it (3.10):
/// each environment reference outside a secret setting resolved now
/// ([`with_environment`]), and each secret given as a placeholder (its
/// text) at a JSON pointer in `unresolved`. `incomplete` is set when a
/// reference that is not a secret cannot be resolved now (an unset
/// variable): its value is unknown until the component is built, and
/// `values` has one that fits the setting in its place.
pub(crate) struct CheckedValues {
    pub(crate) values: BTreeMap<Arc<str>, Value>,
    pub(crate) unresolved: Vec<String>,
    pub(crate) resolved: Vec<ResolvedReference>,
    /// The references to the environment without a value now, those of secret settings
    /// among them.
    pub(crate) missing: Vec<MissingValue>,
    pub(crate) incomplete: bool,
}

pub(crate) fn for_check(
    configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
    schema: &crate::graph::ConfigurationSchema,
) -> CheckedValues {
    struct Found {
        unresolved: Vec<String>,
        missing: Vec<MissingValue>,
        incomplete: bool,
    }
    /// One place in the settings.
    struct Here<'p> {
        position: ConfigurationPosition<'p>,
        pointer: String,
        place: Location,
    }
    fn placeholders(value: &ConfigurationValue, here: &Here<'_>, found: &mut Found) -> Value {
        match value {
            ConfigurationValue::Literal(value) => value.clone(),
            ConfigurationValue::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(name, member)| {
                        let here = Here {
                            position: here.position.member(name),
                            pointer: format!("{}/{}", here.pointer, references::escape(name)),
                            place: here.place.key(name),
                        };
                        (name.to_string(), placeholders(member, &here, found))
                    })
                    .collect(),
            ),
            ConfigurationValue::Array(items) => Value::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let here = Here {
                            position: here.position.item(),
                            pointer: format!("{}/{index}", here.pointer),
                            place: here.place.index(index),
                        };
                        placeholders(item, &here, found)
                    })
                    .collect(),
            ),
            ConfigurationValue::Reference {
                resource,
                key,
                secret,
            } => {
                let text = Value::String(format!("${{{key}}}"));
                found
                    .missing
                    .extend(missing(resource, key, *secret, &here.place));
                if *secret {
                    found.unresolved.push(here.pointer.clone());
                    return text;
                }
                found.incomplete = true;
                here.position.stand_in().unwrap_or(text)
            }
            ConfigurationValue::Fallback { key, .. } => {
                found.incomplete = true;
                let text = || Value::String(format!("${{{key}}}"));
                here.position.stand_in().unwrap_or_else(text)
            }
        }
    }
    let mut resolved = Vec::new();
    let mut problems = Vec::new();
    let mut found = Found {
        unresolved: Vec::new(),
        missing: Vec::new(),
        incomplete: false,
    };
    let values = with_environment(configuration, schema, &mut resolved, &mut problems)
        .iter()
        .map(|(key, value)| {
            let here = Here {
                position: position_of(schema, key),
                pointer: format!("/{}", references::escape(key)),
                place: Location::root().key(key),
            };
            (key.clone(), placeholders(value, &here, &mut found))
        })
        .collect();
    CheckedValues {
        values,
        unresolved: found.unresolved,
        resolved,
        missing: found.missing,
        incomplete: found.incomplete || !problems.is_empty(),
    }
}

/// The position of the setting `key`.
fn position_of<'s>(
    schema: &'s crate::graph::ConfigurationSchema,
    key: &str,
) -> ConfigurationPosition<'s> {
    let field = schema.fields.get(key);
    field
        .and_then(|field| field.constraint.as_ref())
        .map(|constraint| constraint.position())
        .unwrap_or_default()
}

/// The environment variable that a reference reads, and whether it holds JSON.
fn variable<'k>(resource: &ResourceId, key: &'k str) -> Option<(bool, &'k str)> {
    if resource.as_str() != CONFIGURATION_RESOURCE {
        return None;
    }
    match key.split_once(':')? {
        ("env", name) => Some((false, name)),
        ("env-json", name) => Some((true, name)),
        _ => None,
    }
}

/// The reference `key` at `place` when its variable gives no value now.
fn missing(
    resource: &ResourceId,
    key: &str,
    secret: bool,
    place: &Location,
) -> Option<MissingValue> {
    let (json, name) = variable(resource, key)?;
    let why = match std::env::var(name) {
        Err(_) => format!("the environment variable {name} is not set"),
        Ok(text) if json && serde_json::from_str::<Value>(&text).is_err() => {
            format!("the environment variable {name} does not hold JSON")
        }
        Ok(_) => return None,
    };
    Some(MissingValue {
        place: place.to_string(),
        expression: format!("${{{key}}}"),
        why,
        secret,
    })
}

/// `configuration` with each environment reference outside a secret
/// setting replaced by the value it resolves to now, converted to the type
/// its position declares as a build converts it, so that the plugin's
/// schema checks that value (3.10). A variable that is unset, and a value
/// that is not JSON where `${env-json:...}` reads JSON, keep the reference;
/// the latter is returned as a problem, with its place below `config`.
pub(super) fn with_environment(
    configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
    schema: &crate::graph::ConfigurationSchema,
    resolved: &mut Vec<ResolvedReference>,
    problems: &mut Vec<(String, String)>,
) -> BTreeMap<Arc<str>, ConfigurationValue> {
    configuration
        .iter()
        .map(|(key, value)| {
            let position = position_of(schema, key);
            let expected = schema
                .fields
                .get(key)
                .and_then(|field| super::settings::json_type(field.value_type))
                .or_else(|| position.json_type());
            let mut found = Found {
                place: Location::root().key(key),
                resolved,
                problems,
            };
            (
                key.clone(),
                environment(value, expected, &position, &mut found),
            )
        })
        .collect()
}

struct Found<'a> {
    place: Location,
    resolved: &'a mut Vec<ResolvedReference>,
    problems: &'a mut Vec<(String, String)>,
}

impl Found<'_> {
    /// What is found at `place`, which is below this one.
    fn at(&mut self, place: Location) -> Found<'_> {
        Found {
            place,
            resolved: self.resolved,
            problems: self.problems,
        }
    }
}

fn environment(
    value: &ConfigurationValue,
    expected: Option<&str>,
    position: &ConfigurationPosition<'_>,
    found: &mut Found<'_>,
) -> ConfigurationValue {
    let (json, name, default, expression) = match value {
        ConfigurationValue::Reference {
            resource,
            key,
            secret: false,
        } => match variable(resource, key) {
            Some((json, name)) => (json, name, None, format!("${{{key}}}")),
            None => return value.clone(),
        },
        ConfigurationValue::Fallback {
            resource,
            key,
            default,
        } => match variable(resource, key) {
            Some((json, name)) => (
                json,
                name,
                Some(default.clone()),
                format!(
                    "${{{key}:-{}}}",
                    default
                        .as_str()
                        .map_or_else(|| default.to_string(), str::to_owned)
                ),
            ),
            None => return value.clone(),
        },
        ConfigurationValue::Object(members) => {
            return ConfigurationValue::Object(
                members
                    .iter()
                    .map(|(name, member)| {
                        let position = position.member(name);
                        let expected = position.json_type();
                        let mut found = found.at(found.place.key(name));
                        (
                            name.clone(),
                            environment(member, expected, &position, &mut found),
                        )
                    })
                    .collect(),
            )
        }
        ConfigurationValue::Array(items) => {
            let position = position.item();
            let expected = position.json_type();
            return ConfigurationValue::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let mut found = found.at(found.place.index(index));
                        environment(item, expected, &position, &mut found)
                    })
                    .collect(),
            );
        }
        _ => return value.clone(),
    };
    let text = std::env::var(name).ok();
    let resolved = match (text, default) {
        (Some(text), _) if json => match serde_json::from_str::<Value>(&text) {
            Ok(value) => value,
            Err(_) => {
                found.problems.push((
                    found.place.to_string(),
                    format!("`{expression}`: the environment variable {name} does not hold JSON"),
                ));
                return value.clone();
            }
        },
        (Some(text), _) => Value::String(text),
        (None, Some(default)) => default,
        (None, None) => return value.clone(),
    };
    found.resolved.push(ResolvedReference {
        place: found.place.to_string(),
        expression,
    });
    ConfigurationValue::Literal(references::coerce(resolved, expected))
}

/// Resolves the `$${` escape in a structural string, which takes no
/// reference.
pub(super) fn literal_text(text: &str) -> Result<String, String> {
    let mut output = String::new();
    for piece in references::scan(text)? {
        match piece {
            Piece::Text(text) => output.push_str(text),
            Piece::Escape => output.push_str("${"),
            Piece::Reference { .. } => {
                return Err(
                    "references are allowed only inside a `config` block and in settings; this field is structural"
                        .into(),
                )
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structural_string_resolves_the_escape_and_takes_no_reference() {
        assert_eq!(literal_text("$${env:HOST}").as_deref(), Ok("${env:HOST}"));
        assert_eq!(
            literal_text("price ${{after.price}} $${x}").as_deref(),
            Ok("price ${{after.price}} $${x}")
        );
        assert_eq!(
            literal_text("$${secret:A} and $$x").as_deref(),
            Ok("${secret:A} and $$x")
        );
        assert!(literal_text("host=${env:HOST}").is_err());
        assert!(literal_text("${env:HOST").is_err());
    }
}
