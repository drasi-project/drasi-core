// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{data::validate_identifier, ComponentDescriptor};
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
/// Continuous Queries execute as [`ComponentRole::ContinuousModel`] and
/// declare [`ComponentSemanticKind::ContinuousQuery`] on their descriptor. A source that
/// consumes upstream changes or a reaction that emits results uses that
/// same input/output execution contract with its own semantic kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// A component's public kind, separate from its port/lifecycle execution
/// role.
///
/// This is the one kind DrasiLib reports in events, logs, inspection and
/// its graph view. A descriptor may declare it through
/// [`ComponentDescriptor::with_semantic_kind`]; otherwise it follows the role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComponentSemanticKind {
    /// A source.
    Source,
    /// A continuous model.
    ContinuousModel,
    /// A Continuous Query; it executes as a [`ComponentRole::ContinuousModel`].
    ContinuousQuery,
    /// A reaction.
    Reaction,
    /// A service.
    Service,
    /// A bootstrap provider.
    BootstrapProvider,
}

impl From<ComponentRole> for ComponentSemanticKind {
    fn from(role: ComponentRole) -> Self {
        match role {
            ComponentRole::Source => Self::Source,
            ComponentRole::ContinuousModel => Self::ContinuousModel,
            ComponentRole::Reaction => Self::Reaction,
            ComponentRole::Service => Self::Service,
            ComponentRole::BootstrapProvider => Self::BootstrapProvider,
        }
    }
}

impl ComponentSemanticKind {
    /// Returns the kind's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::ContinuousModel => "continuousModel",
            Self::ContinuousQuery => "continuousQuery",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::BootstrapProvider => "bootstrapProvider",
        }
    }

    /// Parses [`Self::as_str`]'s spelling, ignoring ASCII case.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Source,
            Self::ContinuousModel,
            Self::ContinuousQuery,
            Self::Reaction,
            Self::Service,
            Self::BootstrapProvider,
        ]
        .into_iter()
        .find(|kind| kind.as_str().eq_ignore_ascii_case(value))
    }

    /// Returns the declared kind, or the role's kind when none is declared.
    pub fn declared_or_role(role: ComponentRole, declared: Option<Self>) -> Self {
        declared.unwrap_or_else(|| role.into())
    }

    /// Returns the kind a descriptor declares, or the role's kind.
    pub fn for_component(role: ComponentRole, descriptor: &ComponentDescriptor) -> Self {
        Self::declared_or_role(role, descriptor.semantic_kind())
    }
}
