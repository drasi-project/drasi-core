// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{data::validate_identifier, ComponentDescriptor};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct PluginIdentity {
    pub id: Arc<str>,
    pub version: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ImplementationIdentity {
    pub name: Arc<str>,
    pub version: Arc<str>,
    pub plugin: Option<PluginIdentity>,
}

impl ImplementationIdentity {
    pub fn try_new(name: impl Into<Arc<str>>, version: impl Into<Arc<str>>) -> crate::Result<Self> {
        let value = Self {
            name: name.into(),
            version: version.into(),
            plugin: None,
        };
        value.validate()?;
        Ok(value)
    }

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
/// Continuous queries execute as [`ComponentRole::Transformer`] and declare
/// [`ComponentSemanticKind::Query`] on their descriptor. A source that
/// consumes upstream changes or a reaction that emits results uses that
/// same input/output execution contract with its own semantic kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ComponentRole {
    Source,
    Transformer,
    Reaction,
    Service,
    /// Serves bootstrap snapshots through bootstrap output ports only. It has
    /// no data ports and answers addressed bootstrap requests per session.
    BootstrapProvider,
}

impl ComponentRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Transformer => "transformer",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::BootstrapProvider => "bootstrap_provider",
        }
    }
}

/// A component's public kind, separate from its port/lifecycle execution
/// role. This is the one kind DrasiLib reports in events, logs, inspection and
/// its graph view. A descriptor may declare it through
/// [`ComponentDescriptor::with_semantic_kind`]; otherwise it follows the role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ComponentSemanticKind {
    Source,
    Transformer,
    /// A continuous query; it executes as a [`ComponentRole::Transformer`].
    Query,
    Reaction,
    Service,
    BootstrapProvider,
}

impl From<ComponentRole> for ComponentSemanticKind {
    fn from(role: ComponentRole) -> Self {
        match role {
            ComponentRole::Source => Self::Source,
            ComponentRole::Transformer => Self::Transformer,
            ComponentRole::Reaction => Self::Reaction,
            ComponentRole::Service => Self::Service,
            ComponentRole::BootstrapProvider => Self::BootstrapProvider,
        }
    }
}

impl ComponentSemanticKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Transformer => "transformer",
            Self::Query => "query",
            Self::Reaction => "reaction",
            Self::Service => "service",
            Self::BootstrapProvider => "bootstrap_provider",
        }
    }

    /// Parse [`Self::as_str`]'s spelling, ignoring ASCII case.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Source,
            Self::Transformer,
            Self::Query,
            Self::Reaction,
            Self::Service,
            Self::BootstrapProvider,
        ]
        .into_iter()
        .find(|kind| kind.as_str().eq_ignore_ascii_case(value))
    }

    /// The declared kind, or the role's kind when none is declared.
    pub fn declared_or_role(role: ComponentRole, declared: Option<Self>) -> Self {
        declared.unwrap_or_else(|| role.into())
    }

    pub fn for_component(role: ComponentRole, descriptor: &ComponentDescriptor) -> Self {
        Self::declared_or_role(role, descriptor.semantic_kind())
    }
}
