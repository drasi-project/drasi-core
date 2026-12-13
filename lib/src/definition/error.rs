// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Errors of loading and compiling a graph definition.

use std::fmt;

/// One problem of a definition, at its place in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionIssue {
    /// Where the problem is, as a path of keys and list indices, for example
    /// `transformers.late-orders.config.query` or
    /// `reactions.notify.inputs[1].as`. Empty for the document itself.
    pub location: String,
    /// What is wrong.
    pub message: String,
}

impl DefinitionIssue {
    /// A problem at `location`.
    pub fn new(location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for DefinitionIssue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.location.is_empty() {
            formatter.write_str(&self.message)
        } else {
            write!(formatter, "{}: {}", self.location, self.message)
        }
    }
}

/// A definition that cannot be loaded or compiled. It lists every problem
/// found, not only the first.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct DefinitionError {
    /// The problems, in document order.
    pub issues: Vec<DefinitionIssue>,
}

impl DefinitionError {
    /// An error with one problem.
    pub fn single(location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            issues: vec![DefinitionIssue::new(location, message)],
        }
    }

    /// The problem at `location`, if any.
    pub fn at(&self, location: &str) -> Option<&DefinitionIssue> {
        self.issues.iter().find(|issue| issue.location == location)
    }
}

impl fmt::Display for DefinitionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.issues.as_slice() {
            [issue] => write!(formatter, "invalid graph definition: {issue}"),
            issues => {
                write!(
                    formatter,
                    "invalid graph definition ({} problems)",
                    issues.len()
                )?;
                for issue in issues {
                    write!(formatter, "\n  {issue}")?;
                }
                Ok(())
            }
        }
    }
}

/// A location in the document, built from keys and list indices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Location(String);

impl Location {
    pub(crate) fn root() -> Self {
        Self(String::new())
    }

    /// The location of a map key below this one.
    pub(crate) fn key(&self, key: &str) -> Self {
        if self.0.is_empty() {
            Self(key.to_owned())
        } else {
            Self(format!("{}.{key}", self.0))
        }
    }

    /// The location of a list item below this one.
    pub(crate) fn index(&self, index: usize) -> Self {
        Self(format!("{}[{index}]", self.0))
    }

    /// The location of a JSON pointer into `document`, with list indices
    /// written as `[n]`.
    pub(crate) fn of_pointer(document: &serde_json::Value, pointer: &str) -> Self {
        let mut location = Self::root();
        let mut value = Some(document);
        for token in pointer.split('/').skip(1) {
            let token = token.replace("~1", "/").replace("~0", "~");
            match value {
                Some(serde_json::Value::Array(items)) => {
                    let index = token.parse::<usize>().ok();
                    value = index.and_then(|index| items.get(index));
                    location = match index {
                        Some(index) => location.index(index),
                        None => location.key(&token),
                    };
                }
                Some(serde_json::Value::Object(members)) => {
                    value = members.get(&token);
                    location = location.key(&token);
                }
                _ => {
                    value = None;
                    location = location.key(&token);
                }
            }
        }
        location
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}
