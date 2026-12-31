// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Environment and parameter references: evaluating one for a run, and
//! resolving every reference site of a stored desired state (3.10, 3.11).
//!
//! A secret, and an environment reference inside a `config` block, is
//! stored as a [`crate::graph::ConfigurationValue`] reference and resolved
//! when its component is built. Every other environment or parameter
//! reference is kept in the configuration record as a [`ReferenceSite`]; the
//! desired state holds the value it last resolved to, and [`resolve`] fills
//! each site again with the values of this run.

use std::{collections::BTreeMap, sync::Arc};

use drasi_contracts::definition::{ParameterDefinition, REFERENCE_WORDS};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{DesiredInstance, ReferenceAddress, ReferenceSite, ResourceOrigin};
use crate::definition::{DefinitionError, DefinitionIssue};
use crate::graph::{self as g, ConfigurationValue};

/// What references resolve against in one run: the declared parameters and
/// the values the host gives for them. Environment variables are read from
/// the process.
#[derive(Clone, Copy)]
pub(crate) struct Run<'a> {
    pub(crate) declarations: &'a BTreeMap<String, ParameterDefinition>,
    pub(crate) parameters: &'a BTreeMap<String, Value>,
}

impl Run<'_> {
    /// A problem for each given value of a parameter that is not declared.
    pub(crate) fn undeclared(&self) -> Vec<DefinitionIssue> {
        self.parameters
            .keys()
            .filter(|name| !self.declarations.contains_key(*name))
            .map(|name| {
                DefinitionIssue::new(
                    format!("parameters.{name}"),
                    "a value was given for a parameter the configuration does not declare",
                )
            })
            .collect()
    }

    /// The value of parameter `name`: the one given for this run, else the
    /// environment variable its declaration names, converted to the type of
    /// its default, else its default.
    pub(crate) fn parameter(&self, name: &str) -> Result<Value, String> {
        let declaration = self
            .declarations
            .get(name)
            .ok_or_else(|| format!("parameter {name} is not declared under parameters"))?;
        if let Some(value) = self.parameters.get(name) {
            return Ok(value.clone());
        }
        if let Some(text) = declaration.env.as_deref().and_then(variable) {
            return Ok(typed_like(text, declaration.default.as_ref()));
        }
        declaration.default.clone().ok_or_else(|| match &declaration.env {
            Some(env) => format!(
                "parameter {name} has no value: none is given for this run, the environment variable {env} is unset and it has no default"
            ),
            None => format!(
                "parameter {name} has no value: none is given for this run and it has no default"
            ),
        })
    }
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Environment text converted to the type of a parameter's default.
fn typed_like(text: String, default: Option<&Value>) -> Value {
    match default {
        Some(Value::Bool(_)) => text
            .trim()
            .parse::<bool>()
            .map(Value::Bool)
            .unwrap_or(Value::String(text)),
        Some(Value::Number(_)) => serde_json::from_str::<serde_json::Number>(text.trim())
            .map(Value::Number)
            .unwrap_or(Value::String(text)),
        _ => Value::String(text),
    }
}

/// One part of a string that may hold references.
pub(crate) enum Piece<'t> {
    /// Literal text.
    Text(&'t str),
    /// `$${`, which writes a literal `${`.
    Escape,
    /// `${<word><body>}`.
    Reference { word: &'static str, body: &'t str },
}

impl Piece<'_> {
    fn written(&self) -> String {
        match self {
            Self::Text(text) => (*text).to_owned(),
            Self::Escape => "$${".to_owned(),
            Self::Reference { word, body } => format!("${{{word}{body}}}"),
        }
    }
}

/// The parts of `text`. `${` starts a reference only before one of the
/// reference words; any other `${` is literal text.
pub(crate) fn scan(text: &str) -> Result<Vec<Piece<'_>>, String> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(word) = REFERENCE_WORDS
            .iter()
            .find(|word| after.starts_with(**word))
        else {
            pieces.push(Piece::Text(&rest[..start + 2]));
            rest = after;
            continue;
        };
        if rest[..start].ends_with('$') {
            pieces.push(Piece::Text(&rest[..start - 1]));
            pieces.push(Piece::Escape);
            rest = after;
            continue;
        }
        let Some(end) = after.find('}') else {
            return Err(format!("unterminated reference in \"{text}\""));
        };
        pieces.push(Piece::Text(&rest[..start]));
        pieces.push(Piece::Reference {
            word,
            body: &after[word.len()..end],
        });
        rest = &after[end + 1..];
    }
    pieces.push(Piece::Text(rest));
    pieces.retain(|piece| !matches!(piece, Piece::Text("")));
    Ok(pieces)
}

/// The value of `expression` in this run: a whole `${env:...}` is the
/// variable's text, a whole `${param:...}` the parameter's value, and a
/// string with parameter references in it the string they fill.
pub(crate) fn evaluate(expression: &str, run: &Run<'_>) -> Result<Value, String> {
    let pieces = scan(expression)?;
    if let [Piece::Reference { word, body }] = pieces.as_slice() {
        return reference(word, body, run);
    }
    let mut text = String::new();
    for piece in &pieces {
        match piece {
            Piece::Text(literal) => text.push_str(literal),
            Piece::Escape => text.push_str("${"),
            Piece::Reference {
                word: "param:",
                body,
            } => text.push_str(&as_text(run.parameter(body)?, body)?),
            Piece::Reference { .. } => {
                return Err(format!(
                    "only a parameter reference may be part of a longer string; write `{}` as the whole value",
                    piece.written()
                ))
            }
        }
    }
    Ok(Value::String(text))
}

/// `expression` with the references `selected` picks replaced by their
/// values in this run, or None when it picks none. A whole reference becomes
/// its value; in a longer string each picked parameter becomes its text and
/// everything else stays as written.
pub(crate) fn make_permanent(
    expression: &str,
    run: &Run<'_>,
    mut selected: impl FnMut(&str, &str) -> bool,
) -> Result<Option<Value>, String> {
    let pieces = scan(expression)?;
    if !pieces.iter().any(
        |piece| matches!(piece, Piece::Reference { word, body } if selected(word, env_name(word, body))),
    ) {
        return Ok(None);
    }
    if let [Piece::Reference { word, body }] = pieces.as_slice() {
        return reference(word, body, run).map(Some);
    }
    let mut text = String::new();
    for piece in &pieces {
        match piece {
            Piece::Reference {
                word: "param:",
                body,
            } if selected("param:", body) => text.push_str(&as_text(run.parameter(body)?, body)?),
            other => text.push_str(&other.written()),
        }
    }
    Ok(Some(Value::String(text)))
}

/// The variable or parameter a reference names: `NAME` of
/// `${env:NAME:-default}`, else its body.
fn env_name<'b>(word: &str, body: &'b str) -> &'b str {
    match (word, body.split_once(":-")) {
        ("env:", Some((name, _))) => name,
        _ => body,
    }
}

/// The parameters `text` references.
pub(crate) fn parameters_of(text: &str) -> Vec<String> {
    scan(text)
        .map(|pieces| {
            pieces
                .into_iter()
                .filter_map(|piece| match piece {
                    Piece::Reference {
                        word: "param:",
                        body,
                    } => Some(body.to_owned()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `text` holds a parameter reference.
pub(crate) fn has_parameter(text: &str) -> bool {
    scan(text).is_ok_and(|pieces| {
        pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Reference { word: "param:", .. }))
    })
}

fn as_text(value: Value, name: &str) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(format!(
            "parameter {name} is a map or list and cannot be part of a longer string"
        )),
    }
}

fn reference(word: &str, body: &str, run: &Run<'_>) -> Result<Value, String> {
    match word {
        "env:" => {
            let (name, default) = match body.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (body, None),
            };
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err(format!("`${{env:{body}}}` names no environment variable"));
            }
            match (variable(name), default) {
                (Some(text), _) => Ok(Value::String(text)),
                (None, Some(default)) => Ok(Value::String(default.to_owned())),
                (None, None) => Err(format!("the environment variable {name} is unset")),
            }
        }
        "param:" => run.parameter(body),
        "definition:" => Err(format!(
            "`${{definition:{body}}}` is filled only when a definition is read from a file"
        )),
        _ => Err(format!(
            "`${{{word}{body}}}` is allowed only inside a `config` block"
        )),
    }
}

/// A resolved value as the authored type of a setting. A string is also
/// read as JSON, so that environment text fills a number or a boolean.
pub(crate) fn convert<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    let direct = serde_json::from_value::<T>(value.clone());
    let error = match direct {
        Ok(converted) => return Ok(converted),
        Err(error) => error,
    };
    if let Value::String(text) = value {
        if let Ok(parsed) = serde_json::from_str::<Value>(text.trim()) {
            if let Ok(converted) = serde_json::from_value::<T>(parsed) {
                return Ok(converted);
            }
        }
    }
    Err(format!(
        "resolves to {value}, which the setting does not take: {error}"
    ))
}

/// A resolved value as text, for a string setting.
pub(crate) fn text(value: Value) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        other => Err(format!("resolves to {other}, which is not text")),
    }
}

/// A resolved string converted to the JSON type a plugin's schema expects.
pub(crate) fn coerce(value: Value, json_type: Option<&str>) -> Value {
    let Value::String(text) = &value else {
        return value;
    };
    let parsed = match json_type {
        Some("integer") => text
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .or_else(|_| text.trim().parse::<u64>().map(Value::from))
            .ok(),
        Some("number") => text
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        Some("boolean") => text.trim().parse::<bool>().ok().map(Value::from),
        _ => None,
    };
    parsed.unwrap_or(value)
}

/// A stored desired state with every reference site filled with the values
/// of one run.
pub(crate) struct Resolution {
    /// The desired state to run with.
    pub(crate) desired: DesiredInstance,
    /// The sites whose value differs from the stored one.
    pub(crate) changed: Vec<ReferenceSite>,
}

/// Resolves every reference site of `stored` with the values of this run:
/// `parameters` given by the host and the process environment.
///
/// Each problem is reported at the field the reference was written in:
/// an unset environment variable without a default, an undeclared parameter
/// or one without a value, a value the setting does not take, and two
/// references that fill one setting with different values. The authored
/// `instance`, which the state keeps as written, is checked the same way.
pub(crate) fn resolve(
    stored: &DesiredInstance,
    parameters: &BTreeMap<String, Value>,
) -> Result<Resolution, DefinitionError> {
    let run = Run {
        declarations: &stored.parameters,
        parameters,
    };
    let mut issues = run.undeclared();
    let mut desired = stored.clone();
    let mut changed = Vec::new();
    let mut filled: BTreeMap<String, (Value, &ReferenceSite)> = BTreeMap::new();
    for site in &stored.configuration.references {
        let problem = |message: String| {
            DefinitionIssue::new(
                site.location(&stored.topology),
                format!("`{}`: {message}", site.expression),
            )
        };
        let value = match evaluate(&site.expression, &run) {
            Ok(value) => value,
            Err(message) => {
                issues.push(problem(message));
                continue;
            }
        };
        let key = serde_json::to_string(&site.address).unwrap_or_default();
        if let Some((first, other)) = filled.get(&key) {
            if *first != value {
                issues.push(problem(format!(
                    "resolves to {value}, and `{}` (`{}`) to {first}; they fill one setting, so they must be equal",
                    other.location(&stored.topology),
                    other.expression
                )));
            }
            continue;
        }
        match apply(&mut desired, &site.address, &value) {
            Ok(true) => changed.push(site.clone()),
            Ok(false) => {}
            Err(message) => issues.push(problem(message)),
        }
        filled.insert(key, (value, site));
    }
    crate::definition::check_stored_settings(stored, &run, &mut issues);
    if issues.is_empty() {
        Ok(Resolution { desired, changed })
    } else {
        Err(DefinitionError { issues })
    }
}

/// Refuses a site that names an undeclared parameter or a provider the
/// desired state does not declare.
pub(crate) fn validate(desired: &DesiredInstance) -> anyhow::Result<()> {
    for site in &desired.configuration.references {
        for piece in scan(&site.expression).map_err(anyhow::Error::msg)? {
            if let Piece::Reference {
                word: "param:",
                body,
            } = piece
            {
                anyhow::ensure!(
                    desired.parameters.contains_key(body),
                    "the reference of {} names undeclared parameter {body}",
                    site.location(&desired.topology)
                );
            }
        }
        if let ReferenceAddress::Provider {
            role: section,
            name,
            ..
        } = &site.address
        {
            anyhow::ensure!(
                desired
                    .providers
                    .iter()
                    .any(|provider| provider.role == *section && &provider.name == name),
                "the reference of {} names undeclared {} entry {name}",
                site.location(&desired.topology),
                section.section()
            );
        }
    }
    Ok(())
}

/// Stores `value` at `address`; returns whether the stored value changed.
fn apply(
    desired: &mut DesiredInstance,
    address: &ReferenceAddress,
    value: &Value,
) -> Result<bool, String> {
    match address {
        ReferenceAddress::Configuration {
            component,
            pointer,
            json_type,
        } => {
            let value = coerce(value.clone(), json_type.as_deref());
            let specification = desired
                .topology
                .components
                .iter_mut()
                .find(|node| node.descriptor.id() == component)
                .and_then(|node| match &mut node.construction {
                    g::ComponentConstruction::Factory(specification) => Some(specification),
                    g::ComponentConstruction::External { .. } => None,
                })
                .ok_or_else(|| {
                    format!("component {component} has no settings of a component type")
                })?;
            place(&mut specification.configuration, pointer, value)
        }
        ReferenceAddress::Provider {
            role: section,
            name,
            pointer,
            json_type,
        } => {
            let value = coerce(value.clone(), json_type.as_deref());
            let provider = desired
                .providers
                .iter_mut()
                .find(|provider| provider.role == *section && &provider.name == name)
                .and_then(|provider| provider.config.as_mut())
                .ok_or_else(|| format!("{} has no configured entry {name}", section.section()))?;
            let mut changed = place(provider, pointer, value.clone())?;
            let resources: Vec<_> = desired
                .configuration
                .resource_origins
                .iter()
                .filter(|(_, origin)| {
                    matches!(origin, ResourceOrigin::Provider { role: s, name: n } if s == section && n == name)
                })
                .map(|(resource, _)| resource.clone())
                .collect();
            for resource in resources {
                match desired.topology.resource_configurations.get_mut(&resource) {
                    // A memory store's one setting is in its entry itself.
                    Some(g::ResourceEntry::MemoryStateStore { enable_archive })
                        if pointer == "/enableArchive" =>
                    {
                        changed |= set(enable_archive, convert(&value)?)?;
                    }
                    Some(entry) => {
                        if let Some(selector) = selector(entry) {
                            changed |= place(&mut selector.configuration, pointer, value.clone())?;
                        }
                    }
                    None => {}
                }
            }
            Ok(changed)
        }
    }
}

fn selector(
    entry: &mut g::ResourceEntry,
) -> Option<&mut drasi_contracts::resources::ProviderSelector> {
    use drasi_contracts::resources::ProviderReference;
    match entry {
        g::ResourceEntry::SecretStore {
            provider: ProviderReference::Factory(selector),
        }
        | g::ResourceEntry::IdentityProvider {
            provider: ProviderReference::Factory(selector),
            ..
        }
        | g::ResourceEntry::StateStore {
            provider: ProviderReference::Factory(selector),
            ..
        } => Some(selector),
        _ => None,
    }
}

fn set<T: PartialEq>(slot: &mut T, value: T) -> Result<bool, String> {
    let changed = *slot != value;
    *slot = value;
    Ok(changed)
}

/// Stores `value` at `pointer` in a configuration object.
fn place(
    configuration: &mut BTreeMap<Arc<str>, ConfigurationValue>,
    pointer: &str,
    value: Value,
) -> Result<bool, String> {
    let mut tokens = pointer.split('/').skip(1).map(unescape);
    let first = tokens
        .next()
        .ok_or_else(|| format!("`{pointer}` names no configuration setting"))?;
    let rest: Vec<String> = tokens.collect();
    let slot = configuration
        .get_mut(first.as_str())
        .ok_or_else(|| format!("the configuration has no setting `{first}`"))?;
    place_in(slot, &rest, value)
}

fn place_in(
    slot: &mut ConfigurationValue,
    tokens: &[String],
    value: Value,
) -> Result<bool, String> {
    let Some((token, rest)) = tokens.split_first() else {
        return set(slot, ConfigurationValue::Literal(value));
    };
    match slot {
        ConfigurationValue::Object(members) => {
            let member = members
                .get_mut(token.as_str())
                .ok_or_else(|| format!("the configuration has no setting `{token}`"))?;
            place_in(member, rest, value)
        }
        ConfigurationValue::Array(items) => {
            let item = token
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get_mut(index))
                .ok_or_else(|| format!("the configuration has no item `{token}`"))?;
            place_in(item, rest, value)
        }
        ConfigurationValue::Literal(literal) => {
            let pointer: String = tokens
                .iter()
                .map(|token| format!("/{}", escape(token)))
                .collect();
            let target = literal
                .pointer_mut(&pointer)
                .ok_or_else(|| format!("the configuration has nothing at `{pointer}`"))?;
            set(target, value)
        }
        ConfigurationValue::Reference { .. } | ConfigurationValue::Fallback { .. } => {
            Err("the configuration holds a reference there".into())
        }
    }
}

fn unescape(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

/// A JSON pointer token.
pub(crate) fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests;
