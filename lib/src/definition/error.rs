// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Errors of loading and compiling a graph definition.

use std::fmt;

/// One problem of a definition, at its place in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionIssue {
    /// Where the problem is, as a path of keys and list indices, for example
    /// `continuousModels.late-orders.config.query` or
    /// `reactions.notify.inputs[1].toPort`. Empty for the document itself.
    pub location: String,
    /// What is wrong.
    pub message: String,
    /// The compatibility rule the problem breaks (5.5), for example `M1.a`
    /// or `R1`, when it is a refusal of one; the message names it too, in
    /// brackets.
    pub rule: Option<String>,
}

impl DefinitionIssue {
    /// A problem at `location`. A message that names a compatibility rule
    /// in brackets (`[M1.i]`) records that rule.
    pub fn new(location: impl Into<String>, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            location: location.into(),
            rule: rule_of(&message),
            message,
        }
    }
}

/// The first compatibility rule a message names in brackets: `M<n>` with an
/// optional site letter (`M1.i`), or `R<n>`.
fn rule_of(message: &str) -> Option<String> {
    message.split('[').skip(1).find_map(|rest| {
        let rule = rest.split(']').next()?;
        let mut parts = rule.splitn(2, '.');
        let head = parts.next()?;
        let site = parts.next();
        let numbered = |prefix: char| {
            head.strip_prefix(prefix).is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
            })
        };
        let valid = match site {
            None => numbered('M') || numbered('R'),
            Some(site) => {
                numbered('M')
                    && !site.is_empty()
                    && site.bytes().all(|byte| byte.is_ascii_lowercase())
            }
        };
        valid.then(|| rule.to_owned())
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issue_records_the_rule_its_message_names() {
        for (message, rule) in [
            (
                "`late` keeps data in `main`, which provides `persistence`, and requires `stableComponentIds` [M1.i]; the configuration store is in memory",
                Some("M1.i"),
            ),
            ("an activation cycle [R1]: a waits for b", Some("R1")),
            ("`a` requires `restartableOutput` of `b` [M1.a]; see [R4]", Some("M1.a")),
            ("no rule here", None),
            ("a list index [0] and a name [orders]", None),
            ("not a rule [M1.I] nor [Mx] nor [R] nor [M1.]", None),
        ] {
            let issue = DefinitionIssue::new("sources.orders", message);
            assert_eq!(issue.rule.as_deref(), rule, "{message}");
            assert_eq!(issue.message, message, "the message keeps its shape");
            assert_eq!(issue.to_string(), format!("sources.orders: {message}"));
        }
    }
}
