// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reading a definition: YAML, parameters, `${definition:dir}` and the
//! structure check.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::error::Location;
use super::{DefinitionError, DefinitionIssue, GraphDefinition, GRAPH_DEFINITION_VERSION};

/// Reading and writing a [`GraphDefinition`] as YAML.
///
/// Loading substitutes the document's parameters, from the environment
/// variable each names or else its default, and checks the document's
/// structure. Every problem is reported with its location.
pub trait GraphDefinitionExt: Sized {
    /// Reads a definition from YAML text. `${definition:dir}` is refused,
    /// because text has no directory.
    ///
    /// # Errors
    ///
    /// Returns every problem of the document, with its location.
    fn from_yaml(text: &str) -> Result<Self, DefinitionError>;

    /// Reads a definition from a YAML file. `${definition:dir}` is the
    /// file's directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read, and otherwise every
    /// problem of the document, with its location.
    fn from_path(path: impl AsRef<Path>) -> Result<Self, DefinitionError>;

    /// Writes the definition as YAML.
    fn to_yaml(&self) -> String;
}

impl GraphDefinitionExt for GraphDefinition {
    fn from_yaml(text: &str) -> Result<Self, DefinitionError> {
        load(text, &LoadOptions::default())
    }

    fn from_path(path: impl AsRef<Path>) -> Result<Self, DefinitionError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|error| {
            DefinitionError::single("", format!("cannot read {}: {error}", path.display()))
        })?;
        load(
            &text,
            &LoadOptions {
                directory: Some(
                    path.parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from(".")),
                ),
                ..LoadOptions::default()
            },
        )
    }

    fn to_yaml(&self) -> String {
        // The definition types have string keys and serializable values only.
        yaml_serde::to_string(self)
            .unwrap_or_else(|error| format!("# the definition cannot be written: {error}\n"))
    }
}

/// How a document is loaded.
#[derive(Debug, Clone, Default)]
pub(crate) struct LoadOptions {
    /// Parameter values the host supplies; they take precedence over the
    /// environment and the defaults.
    pub(crate) parameters: BTreeMap<String, Value>,
    /// The directory of the definition file, for `${definition:dir}`.
    pub(crate) directory: Option<PathBuf>,
}

/// Loads a definition from YAML text.
pub(crate) fn load(text: &str, options: &LoadOptions) -> Result<GraphDefinition, DefinitionError> {
    let document: Value = yaml_serde::from_str(text).map_err(|error| {
        DefinitionError::single("", format!("the document is not YAML: {error}"))
    })?;
    load_value(document, options)
}

/// Loads a definition from a parsed document.
pub(crate) fn load_value(
    mut document: Value,
    options: &LoadOptions,
) -> Result<GraphDefinition, DefinitionError> {
    let Some(sections) = document.as_object_mut() else {
        return Err(DefinitionError::single(
            "",
            "a graph definition is a map of sections",
        ));
    };
    let mut issues = Vec::new();
    let declared = sections.remove("parameters");
    let values = parameter_values(declared.as_ref(), options, &mut issues);
    substitute(
        &mut document,
        &Location::root(),
        &values,
        options.directory.as_deref(),
        &mut issues,
    );
    if !issues.is_empty() {
        return Err(DefinitionError { issues });
    }
    for issue in drasi_contracts::definition::check_structure(&document) {
        let location = Location::of_pointer(&document, &issue.pointer);
        issues.push(DefinitionIssue::new(location.as_str(), issue.message));
    }
    if let Some(version) = document.get("version").and_then(Value::as_u64) {
        if version != u64::from(GRAPH_DEFINITION_VERSION) {
            issues.push(DefinitionIssue::new(
                "version",
                format!(
                    "unsupported format version {version}; this release reads version {GRAPH_DEFINITION_VERSION}"
                ),
            ));
        }
    }
    if !issues.is_empty() {
        return Err(DefinitionError { issues });
    }
    serde_json::from_value(document).map_err(|error| DefinitionError::single("", error.to_string()))
}

/// The value of each declared parameter.
fn parameter_values(
    declared: Option<&Value>,
    options: &LoadOptions,
    issues: &mut Vec<DefinitionIssue>,
) -> BTreeMap<String, Value> {
    let section = Location::root().key("parameters");
    let empty = serde_json::Map::new();
    let parameters = match declared {
        None => &empty,
        Some(Value::Object(parameters)) => parameters,
        Some(_) => {
            issues.push(DefinitionIssue::new(
                section.as_str(),
                "parameters is a map of parameter names",
            ));
            &empty
        }
    };
    for name in options.parameters.keys() {
        if !parameters.contains_key(name) {
            issues.push(DefinitionIssue::new(
                section.key(name).as_str(),
                "a value was supplied for a parameter the definition does not declare",
            ));
        }
    }
    let mut values = BTreeMap::new();
    for (name, declaration) in parameters {
        let location = section.key(name);
        let Some(declaration) = declaration.as_object() else {
            issues.push(DefinitionIssue::new(
                location.as_str(),
                "a parameter is a map of default, description and env",
            ));
            continue;
        };
        if let Some(key) = declaration
            .keys()
            .find(|key| !["default", "description", "env"].contains(&key.as_str()))
        {
            issues.push(DefinitionIssue::new(
                location.key(key).as_str(),
                "unknown key",
            ));
            continue;
        }
        let default = declaration.get("default");
        let environment = match declaration.get("env") {
            None => None,
            Some(Value::String(variable)) => std::env::var(variable).ok(),
            Some(_) => {
                issues.push(DefinitionIssue::new(
                    location.key("env").as_str(),
                    "env names an environment variable",
                ));
                continue;
            }
        };
        let value = if let Some(value) = options.parameters.get(name) {
            value.clone()
        } else if let Some(text) = environment {
            typed_like(text, default)
        } else if let Some(default) = default {
            default.clone()
        } else {
            issues.push(DefinitionIssue::new(
                location.as_str(),
                "the parameter has no value: the host supplies none, its env variable is unset and it has no default",
            ));
            continue;
        };
        values.insert(name.clone(), value);
    }
    values
}

/// Environment text converted to the type of the parameter's default.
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

/// Replaces `${param:NAME}` and `${definition:dir}` in every string of
/// `value`. A placeholder that is the whole string keeps its value's type.
fn substitute(
    value: &mut Value,
    location: &Location,
    parameters: &BTreeMap<String, Value>,
    directory: Option<&Path>,
    issues: &mut Vec<DefinitionIssue>,
) {
    match value {
        Value::String(text) => match expand(text, parameters, directory) {
            Ok(Some(expanded)) => *value = expanded,
            Ok(None) => {}
            Err(message) => issues.push(DefinitionIssue::new(location.as_str(), message)),
        },
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                substitute(item, &location.index(index), parameters, directory, issues);
            }
        }
        Value::Object(members) => {
            for (key, member) in members.iter_mut() {
                substitute(member, &location.key(key), parameters, directory, issues);
            }
        }
        _ => {}
    }
}

/// The placeholders the loader substitutes.
const LOAD_PREFIXES: [&str; 2] = ["param:", "definition:"];

/// The expansion of one string, or `None` when it has no placeholder.
fn expand(
    text: &str,
    parameters: &BTreeMap<String, Value>,
    directory: Option<&Path>,
) -> Result<Option<Value>, String> {
    if !LOAD_PREFIXES
        .iter()
        .any(|prefix| text.contains(&format!("${{{prefix}")))
    {
        return Ok(None);
    }
    // A placeholder that is the whole value keeps the value's type.
    if let Some(inner) = text
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        if !inner.contains('}') {
            if let Some(prefix) = LOAD_PREFIXES
                .iter()
                .find(|prefix| inner.starts_with(**prefix))
            {
                return replacement(prefix, &inner[prefix.len()..], parameters, directory)
                    .map(Some);
            }
        }
    }
    let mut output = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(prefix) = LOAD_PREFIXES
            .iter()
            .find(|prefix| after.starts_with(**prefix))
        else {
            output.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        };
        // `$${` writes a literal `${`; the escape is kept for the compiler,
        // which resolves it for every placeholder word.
        if rest[..start].ends_with('$') {
            output.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        }
        let Some(end) = after.find('}') else {
            return Err(format!("unterminated placeholder in \"{text}\""));
        };
        output.push_str(&rest[..start]);
        let name = &after[prefix.len()..end];
        match replacement(prefix, name, parameters, directory)? {
            Value::String(text) => output.push_str(&text),
            Value::Number(number) => output.push_str(&number.to_string()),
            Value::Bool(flag) => output.push_str(&flag.to_string()),
            Value::Null => {}
            _ => {
                return Err(format!(
                    "parameter {name} is a map or list and cannot be part of a longer string"
                ))
            }
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    Ok(Some(Value::String(output)))
}

/// The value of one placeholder.
fn replacement(
    prefix: &str,
    name: &str,
    parameters: &BTreeMap<String, Value>,
    directory: Option<&Path>,
) -> Result<Value, String> {
    if prefix == "param:" {
        return parameters
            .get(name)
            .cloned()
            .ok_or_else(|| format!("parameter {name} is not declared"));
    }
    if name != "dir" {
        return Err(format!("unknown placeholder ${{definition:{name}}}"));
    }
    let directory = directory
        .ok_or_else(|| "${definition:dir} needs a definition read from a file".to_owned())?;
    Ok(Value::String(directory.display().to_string()))
}

#[cfg(test)]
mod tests;
