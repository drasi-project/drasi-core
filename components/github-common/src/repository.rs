// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Repository names (`owner/name`) and the selectors a source serves
//! (`owner/name` or `owner/*`). GitHub compares owner and repository names
//! without regard to case, and so do these types.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The longest owner login GitHub allows.
const MAX_OWNER: usize = 39;
/// The longest repository name GitHub allows.
const MAX_NAME: usize = 100;

/// A repository's full name, `owner/name`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepositoryName {
    owner: String,
    name: String,
}

impl RepositoryName {
    /// Parses `owner/name`.
    ///
    /// # Errors
    ///
    /// Returns an error unless `text` is an owner login (letters, digits and
    /// `-`) and a repository name (letters, digits, `.`, `_` and `-`).
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let (owner, name) = text
            .split_once('/')
            .ok_or_else(|| anyhow::anyhow!("'{text}' is not owner/name"))?;
        anyhow::ensure!(valid_owner(owner), "'{owner}' is not a GitHub owner");
        anyhow::ensure!(
            valid_name(name) && name != "*",
            "'{name}' is not a repository name"
        );
        Ok(Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    /// The owner's login.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The repository's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `owner/name`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// The case-insensitive key GitHub compares names by.
    pub fn key(&self) -> String {
        self.full_name().to_ascii_lowercase()
    }
}

impl PartialEq for RepositoryName {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}
impl Eq for RepositoryName {}

impl std::hash::Hash for RepositoryName {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl PartialOrd for RepositoryName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for RepositoryName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl fmt::Display for RepositoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

impl TryFrom<String> for RepositoryName {
    type Error = anyhow::Error;
    fn try_from(value: String) -> anyhow::Result<Self> {
        Self::parse(&value)
    }
}

impl From<RepositoryName> for String {
    fn from(value: RepositoryName) -> Self {
        value.full_name()
    }
}

/// The repositories a source serves: one repository, or every repository of
/// an owner (`owner/*`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum RepositorySelector {
    /// One repository.
    Repository(RepositoryName),
    /// Every repository of the owner.
    Owner(String),
}

impl RepositorySelector {
    /// Parses `owner/name` or `owner/*`.
    ///
    /// # Errors
    ///
    /// Returns an error for anything else.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        match text.split_once('/') {
            Some((owner, "*")) => {
                anyhow::ensure!(valid_owner(owner), "'{owner}' is not a GitHub owner");
                Ok(Self::Owner(owner.to_owned()))
            }
            _ => Ok(Self::Repository(RepositoryName::parse(text)?)),
        }
    }

    /// The owner whose repositories the selector names.
    pub fn owner(&self) -> &str {
        match self {
            Self::Repository(repository) => repository.owner(),
            Self::Owner(owner) => owner,
        }
    }

    /// Whether the selector names `repository`.
    pub fn serves(&self, repository: &RepositoryName) -> bool {
        match self {
            Self::Repository(name) => name == repository,
            Self::Owner(owner) => owner.eq_ignore_ascii_case(repository.owner()),
        }
    }
}

impl fmt::Display for RepositorySelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repository(repository) => repository.fmt(f),
            Self::Owner(owner) => write!(f, "{owner}/*"),
        }
    }
}

impl TryFrom<String> for RepositorySelector {
    type Error = anyhow::Error;
    fn try_from(value: String) -> anyhow::Result<Self> {
        Self::parse(&value)
    }
}

impl From<RepositorySelector> for String {
    fn from(value: RepositorySelector) -> Self {
        value.to_string()
    }
}

/// Whether any of `selectors` serves `repository`.
pub fn serves(selectors: &[RepositorySelector], repository: &RepositoryName) -> bool {
    selectors.iter().any(|selector| selector.serves(repository))
}

fn valid_owner(owner: &str) -> bool {
    (1..=MAX_OWNER).contains(&owner.len())
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        && name != "."
        && name != ".."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_selectors_parse_and_compare_without_case() -> anyhow::Result<()> {
        let name = RepositoryName::parse("Drasi-Project/drasi-server")?;
        assert_eq!(name, RepositoryName::parse("drasi-project/Drasi-Server")?);
        assert_eq!(name.full_name(), "Drasi-Project/drasi-server");
        assert_eq!(name.key(), "drasi-project/drasi-server");
        let owner = RepositorySelector::parse("drasi-project/*")?;
        assert!(owner.serves(&name));
        assert!(RepositorySelector::parse("drasi-project/drasi-server")?.serves(&name));
        assert!(!RepositorySelector::parse("drasi-project/drasi-core")?.serves(&name));
        assert!(!RepositorySelector::parse("other/*")?.serves(&name));
        assert_eq!(owner.to_string(), "drasi-project/*");
        let parsed: Vec<RepositorySelector> =
            serde_json::from_value(serde_json::json!(["a/b", "c/*"]))?;
        assert_eq!(
            serde_json::to_value(&parsed)?,
            serde_json::json!(["a/b", "c/*"])
        );
        Ok(())
    }

    #[test]
    fn malformed_names_are_refused() {
        for text in [
            "",
            "owner",
            "/name",
            "owner/",
            "own er/name",
            "owner/na me",
            "owner/..",
            "a/b/c",
            "owner/*x",
        ] {
            assert!(RepositorySelector::parse(text).is_err(), "{text}");
        }
        assert!(RepositoryName::parse("owner/*").is_err());
        assert!(RepositoryName::parse(&format!("{}/x", "a".repeat(40))).is_err());
    }
}
