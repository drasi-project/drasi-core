// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reading a definition: YAML, `${definition:dir}`, the parameter
//! declarations and the structure check. References, parameters included,
//! are kept as written; they are resolved for each run (3.10, 3.11).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::error::Location;
use super::{DefinitionError, DefinitionIssue, GraphDefinition, GRAPH_DEFINITION_VERSION};

/// Reading and writing a [`GraphDefinition`] as YAML.
///
/// Loading fills `${definition:dir}` and checks the document's structure;
/// every other reference, parameters included, is kept as written. Every
/// problem is reported with its location.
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

    /// Writes the definition as YAML: its sections in the order of the
    /// format and every map's keys sorted, without anchors or comments.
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
            },
        )
    }

    fn to_yaml(&self) -> String {
        // Sections in the order of 3.1 and every other map's keys sorted
        // (3.13 rules 1 and 2): a JSON object's keys are sorted.
        let written = serde_json::to_value(self).and_then(|document| {
            let mut sections = yaml_serde::Mapping::new();
            for key in SECTIONS {
                if let Some(value) = document.get(key) {
                    sections.insert(
                        yaml_serde::Value::String(key.to_owned()),
                        yaml_serde::to_value(value).map_err(serde::ser::Error::custom)?,
                    );
                }
            }
            yaml_serde::to_string(&sections).map_err(serde::ser::Error::custom)
        });
        written.unwrap_or_else(|error| format!("# the definition cannot be written: {error}\n"))
    }
}

/// The sections of a definition in the order of 3.1.
const SECTIONS: [&str; 13] = [
    "version",
    "parameters",
    "instance",
    "defaults",
    "isolation",
    "stateStores",
    "secretStores",
    "identityProviders",
    "sources",
    "bootstrapProviders",
    "continuousModels",
    "reactions",
    "services",
];

/// The message `check_structure` gives a key the format does not have.
const UNKNOWN_KEY: &str = "unknown key";

/// How a document is loaded.
#[derive(Debug, Clone, Default)]
pub(crate) struct LoadOptions {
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
    if !document.is_object() {
        return Err(DefinitionError::single(
            "",
            "a graph definition is a map of sections",
        ));
    }
    let mut issues = Vec::new();
    substitute(
        &mut document,
        &Location::root(),
        options.directory.as_deref(),
        &mut issues,
    );
    if !issues.is_empty() {
        return Err(DefinitionError { issues });
    }
    for issue in drasi_contracts::definition::check_structure(&document) {
        let location = Location::of_pointer(&document, &issue.pointer);
        let message = match document.pointer(&issue.pointer) {
            // A reference the schema refuses at a position that takes no
            // reference; any other problem there, such as an unknown key,
            // is reported as it is.
            Some(Value::String(text))
                if drasi_contracts::definition::holds_reference(text)
                    && issue.message != UNKNOWN_KEY =>
            {
                let field = issue
                    .pointer
                    .rsplit('/')
                    .find(|token| token.parse::<usize>().is_err())
                    .unwrap_or_default();
                format!(
                    "`{field}` takes no reference: it is part of the graph's shape, or a setting written literally"
                )
            }
            _ => issue.message,
        };
        issues.push(DefinitionIssue::new(location.as_str(), message));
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
    parameters(document.get("parameters"), &mut issues);
    identities(&document, &mut issues);
    if !issues.is_empty() {
        return Err(DefinitionError { issues });
    }
    serde_json::from_value(document).map_err(|error| DefinitionError::single("", error.to_string()))
}

/// Checks the names of the declared parameters and of the environment
/// variables they read.
fn parameters(declared: Option<&Value>, issues: &mut Vec<DefinitionIssue>) {
    let Some(Value::Object(parameters)) = declared else {
        return;
    };
    let section = Location::root().key("parameters");
    for (name, declaration) in parameters {
        let location = section.key(name);
        if name.is_empty()
            || name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '{' | '}' | '$'))
        {
            issues.push(DefinitionIssue::new(
                location.as_str(),
                "a parameter name is not empty and has no whitespace, control characters, `$`, `{` or `}`",
            ));
        }
        if let Some(Value::String(variable)) = declaration.get("env") {
            if variable.is_empty()
                || variable
                    .chars()
                    .any(|c| c == '=' || c.is_control() || c.is_whitespace())
            {
                issues.push(DefinitionIssue::new(
                    location.key("env").as_str(),
                    "env names an environment variable: not empty, without `=`, whitespace or control characters",
                ));
            }
        }
    }
}

/// Refuses a reference as a component's `id`, which names its stored data.
fn identities(document: &Value, issues: &mut Vec<DefinitionIssue>) {
    for section in super::RoleSection::ALL {
        let Some(Value::Object(components)) = document.get(section.key()) else {
            continue;
        };
        for (name, entry) in components {
            if let Some(Value::String(id)) = entry.get("id") {
                if drasi_contracts::definition::holds_reference(id) {
                    issues.push(DefinitionIssue::new(
                        Location::root()
                            .key(section.key())
                            .key(name)
                            .key("id")
                            .as_str(),
                        "`id` takes no reference: it is part of the graph's shape, or a setting written literally",
                    ));
                }
            }
        }
    }
}

/// Replaces `${definition:dir}` in every string of `value`. Every other
/// reference is kept as written, and so is the `$${` escape.
fn substitute(
    value: &mut Value,
    location: &Location,
    directory: Option<&Path>,
    issues: &mut Vec<DefinitionIssue>,
) {
    match value {
        Value::String(text) => match expand(text, directory) {
            Ok(Some(expanded)) => *text = expanded,
            Ok(None) => {}
            Err(message) => issues.push(DefinitionIssue::new(location.as_str(), message)),
        },
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                substitute(item, &location.index(index), directory, issues);
            }
        }
        Value::Object(members) => {
            for (key, member) in members.iter_mut() {
                substitute(member, &location.key(key), directory, issues);
            }
        }
        _ => {}
    }
}

/// The placeholder the loader fills.
const DIRECTORY: &str = "definition:";

/// The expansion of one string, or `None` when it has no placeholder.
fn expand(text: &str, directory: Option<&Path>) -> Result<Option<String>, String> {
    if !text.contains("${definition:") {
        return Ok(None);
    }
    let mut output = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        // `$${` writes a literal `${`; the escape is kept for the compiler.
        if !after.starts_with(DIRECTORY) || rest[..start].ends_with('$') {
            output.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        }
        let Some(end) = after.find('}') else {
            return Err(format!("unterminated placeholder in \"{text}\""));
        };
        let name = &after[DIRECTORY.len()..end];
        if name != "dir" {
            return Err(format!("unknown placeholder ${{definition:{name}}}"));
        }
        let directory = directory
            .ok_or_else(|| "${definition:dir} needs a definition read from a file".to_owned())?;
        output.push_str(&rest[..start]);
        output.push_str(&directory.display().to_string());
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    Ok(Some(output))
}

#[cfg(test)]
mod tests;
