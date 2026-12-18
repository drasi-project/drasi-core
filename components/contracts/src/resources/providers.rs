// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider references: `stateStore`, `secretStore` and `identityProvider`
//! entries name a provider either as a host instance (`"provider": "<name>"`)
//! or as a factory the graph constructs (`"provider": {"kind", "version"?,
//! "configurationVersion", "configuration"}`).

use std::{collections::BTreeMap, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::data::ResourceId;
use crate::ConfigurationValue;

/// A provider factory and its configuration. Configuration values use
/// [`ConfigurationValue`]'s serialized form: `{"Literal": value}` or
/// `{"Reference": {"resource", "key", "secret"}}`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProviderSelector {
    /// The provider kind (implementation name), such as
    /// `drasi.secret-store/file`.
    pub kind: String,
    /// The implementation version; needed only when several are registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The provider's configuration version.
    pub configuration_version: u32,
    /// The provider's configuration.
    #[serde(default)]
    pub configuration: BTreeMap<Arc<str>, ConfigurationValue>,
}

impl std::fmt::Debug for ProviderSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSelector")
            .field("kind", &self.kind)
            .field("version", &self.version)
            .field("configuration_version", &self.configuration_version)
            .field(
                "configuration",
                &self.configuration.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ProviderSelector {
    /// A selector of the provider `kind` with an empty configuration.
    pub fn new(kind: impl Into<String>, configuration_version: u32) -> Self {
        Self {
            kind: kind.into(),
            version: None,
            configuration_version,
            configuration: BTreeMap::new(),
        }
    }

    /// Adds a literal configuration value.
    pub fn with_literal(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.configuration
            .insert(Arc::from(key), ConfigurationValue::Literal(value.into()));
        self
    }

    /// Adds a configuration value read from `resource`'s resolver under
    /// `reference`.
    ///
    /// # Panics
    ///
    /// Panics when `resource` is not a valid resource identifier.
    // INVARIANT: callers pass a literal, valid resource identifier.
    #[allow(clippy::expect_used)]
    pub fn with_reference(
        mut self,
        key: &str,
        resource: &str,
        reference: &str,
        secret: bool,
    ) -> Self {
        self.configuration.insert(
            Arc::from(key),
            ConfigurationValue::Reference {
                resource: ResourceId::try_new(resource).expect("valid resource identifier"),
                key: Arc::from(reference),
                secret,
            },
        );
        self
    }
}

/// A provider entry's reference to a host instance or a factory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ProviderReference {
    /// A named host instance, including an object the program supplied.
    Instance(String),
    /// A provider factory the graph constructs.
    Factory(ProviderSelector),
}
