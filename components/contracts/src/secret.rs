// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A configuration value that must not be printed.

use serde::{Deserialize, Serialize};

/// A configuration string, such as a token or private key, that is never
/// printed by `Debug`. Serialization is transparent: a component's
/// `configuration()` is the persistence hook and must return the configured
/// value. The Host resolves a secret reference at a declared secret position
/// before the component sees the value.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    /// Returns a secret holding `value`.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the secret's text; keep it out of logs.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Returns whether the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<redacted>")
    }
}
