// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A configuration value that must not be printed.

use serde::{Deserialize, Serialize};

/// A configuration string, such as a token or private key, that is never
/// printed by `Debug`. Serialization is transparent: a component's
/// `configuration()` is the persistence hook and must return the configured
/// value. The Host resolves a secret reference at a declared secret position
/// before the component sees the value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("<redacted>")
    }
}
