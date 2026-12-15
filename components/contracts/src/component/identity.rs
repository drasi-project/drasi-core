// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::data::validate_identifier;
use std::sync::Arc;

/// The plugin package an implementation comes from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PluginIdentity {
    /// The plugin's identifier.
    pub id: Arc<str>,
    /// The plugin's version.
    pub version: Arc<str>,
}

/// The implementation a component runs: its kind, version and plugin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ImplementationIdentity {
    /// The kind, such as `drasi.source/postgres-transactions`.
    pub name: Arc<str>,
    /// The implementation version.
    pub version: Arc<str>,
    /// The plugin that provides the implementation, if any.
    pub plugin: Option<PluginIdentity>,
}

impl ImplementationIdentity {
    /// Returns a validated identity without a plugin.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty name or version, or one with whitespace or
    /// control characters.
    pub fn try_new(name: impl Into<Arc<str>>, version: impl Into<Arc<str>>) -> crate::Result<Self> {
        let value = Self {
            name: name.into(),
            version: version.into(),
            plugin: None,
        };
        value.validate()?;
        Ok(value)
    }

    /// The parsed kind.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is not `<publisher>.<role>/<name>`.
    pub fn kind(&self) -> Result<crate::Kind<'_>, crate::KindError> {
        crate::Kind::parse(&self.name)
    }

    /// The parsed kind of an implementation used in `role`.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is not `<publisher>.<role>/<name>` or
    /// names another role.
    pub fn kind_as(
        &self,
        role: impl Into<crate::Role>,
    ) -> Result<crate::Kind<'_>, crate::KindError> {
        crate::Kind::parse_as(&self.name, role)
    }

    /// Checks every identifier of the identity.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty identifier or one with whitespace or control
    /// characters.
    pub fn validate(&self) -> crate::Result<()> {
        validate_identifier("implementation", &self.name)?;
        validate_identifier("implementation version", &self.version)?;
        if let Some(plugin) = &self.plugin {
            validate_identifier("plugin", &plugin.id)?;
            validate_identifier("plugin version", &plugin.version)?;
        }
        Ok(())
    }
}

/// A component's execution role: its port shape and lifecycle contract.
///
/// A Continuous Query is a [`ComponentRole::ContinuousModel`] whose
/// descriptor says so ([`crate::ComponentDescriptor::with_continuous_query`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ComponentRole {
    /// Brings changes into the graph from an external system.
    Source,
    /// A continuous model: keeps its state up to date from the changes on its
    /// inputs and writes changes on its outputs when that state changes.
    ContinuousModel,
    /// Delivers its inputs outside the graph; it has no outputs.
    Reaction,
    /// Runs alongside the graph without data ports.
    Service,
    /// Serves bootstrap snapshots through bootstrap output ports only. It has
    /// no data ports and answers addressed bootstrap requests per session.
    BootstrapProvider,
}

impl ComponentRole {
    /// Every graph component role.
    pub const ALL: [Self; 5] = [
        Self::Source,
        Self::ContinuousModel,
        Self::Reaction,
        Self::Service,
        Self::BootstrapProvider,
    ];

    /// Parses [`Self::as_str`]'s spelling, ignoring ASCII case.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str().eq_ignore_ascii_case(value))
    }

    /// Returns the role's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::ContinuousModel => "continuousModel",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::BootstrapProvider => "bootstrapProvider",
        }
    }
}
