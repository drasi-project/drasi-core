// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Resource entries: the typed settings DrasiLib stores in a desired topology
//! for each declared resource. A host's resource resolver turns an entry into
//! a live resource; the backend implementations stay in the host. Every
//! resolver resolves the shared kinds it supports and refuses any other kind
//! by its name ([`ResourceEntry::kind_name`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::data::{ComponentId, ResourceId};
use crate::{ImplementationIdentity, QueryPublicationMode};

mod providers;
mod services;
#[cfg(test)]
mod tests;

pub use providers::{ProviderReference, ProviderSelector};
pub use services::{
    OutputSnapshotSelector, OutputSnapshots, SourceTimeMergeStorage, SOURCE_TIME_MERGE_STORAGE_KIND,
};

fn is_false(value: &bool) -> bool {
    !*value
}

/// The stored settings of one resource, tagged by `kind`.
///
/// The shared kinds describe what DrasiLib builds from a definition. A host
/// may add kinds of its own as [`ResourceEntry::Custom`] entries, whose
/// qualified names cannot collide with a shared kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ResourceEntry {
    /// A volatile in-process memory store.
    MemoryStateStore {
        /// Keep each element's history, which past-value functions need.
        #[serde(default, skip_serializing_if = "is_false")]
        enable_archive: bool,
    },
    /// A declared state store, from a named host provider or a provider
    /// factory the graph constructs.
    StateStore {
        /// The host provider instance or provider factory.
        provider: ProviderReference,
        /// The implementation a host provider instance must have.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        implementation: Option<ImplementationIdentity>,
        /// The configuration version a host provider instance must have.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        configuration_version: Option<u32>,
        /// Ask the host for a private, empty location it removes at shutdown.
        #[serde(default, skip_serializing_if = "is_false")]
        temporary: bool,
    },
    /// A stateful component's processing storage. Its store is the entry's
    /// single resource dependency, of purpose `StateStore`.
    Processing {
        /// How the component publishes output relative to its commit.
        #[serde(default)]
        publication: QueryPublicationMode,
    },
    /// A declared secret store, bound as a configuration resolver for
    /// `secret:NAME` and `secret-json:NAME` references.
    SecretStore {
        /// The host provider instance or provider factory.
        provider: ProviderReference,
    },
    /// A declared identity provider.
    IdentityProvider {
        /// The host provider instance or provider factory.
        provider: ProviderReference,
        /// Properties fixed by the operator; they override properties that
        /// components supply.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        context: BTreeMap<String, String>,
    },
    /// The resolver for environment references. It has no settings, so the
    /// stored state never holds a secret value.
    Configuration {},
    /// A component's saved input positions.
    SourceProgress {
        /// The component whose input positions are saved.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
        /// The component's state store resource, which is the entry's only
        /// dependency and decides its durability.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        state_store: ResourceId,
    },
    /// Readers of current output.
    OutputSnapshots(OutputSnapshots),
    /// The middleware registry.
    Middleware {},
    /// A time merge's durable buffer.
    SourceTimeMergeStorage(SourceTimeMergeStorage),
    /// A host's own kind. DrasiLib stores it without reading `config`.
    Custom {
        /// The qualified kind name, `<family>/<name>`.
        name: String,
        /// The host's settings.
        #[serde(default)]
        config: serde_json::Value,
    },
}

/// A resource entry that fails validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResourceEntryError {
    /// A custom kind name is not of the form `<family>/<name>`.
    #[error("custom resource kind {name:?} must be qualified as <family>/<name>")]
    UnqualifiedCustomKind {
        /// The refused name.
        name: String,
    },
}

impl ResourceEntry {
    /// A custom entry of the qualified kind `name` (`<family>/<name>`).
    ///
    /// # Errors
    ///
    /// Returns an error when `name` is not qualified.
    pub fn custom(
        name: impl Into<String>,
        config: serde_json::Value,
    ) -> Result<Self, ResourceEntryError> {
        let entry = Self::Custom {
            name: name.into(),
            config,
        };
        entry.validate()?;
        Ok(entry)
    }

    /// Checks what deserialization cannot: a custom kind's name is qualified.
    ///
    /// # Errors
    ///
    /// Returns an error for a custom entry whose name is not `<family>/<name>`.
    pub fn validate(&self) -> Result<(), ResourceEntryError> {
        if let Self::Custom { name, .. } = self {
            let qualified = name.split_once('/').is_some_and(|(family, local)| {
                [family, local].iter().all(|part| {
                    !part.is_empty()
                        && !part
                            .chars()
                            .any(|c| c == '/' || c.is_whitespace() || c.is_control())
                })
            });
            if !qualified {
                return Err(ResourceEntryError::UnqualifiedCustomKind { name: name.clone() });
            }
        }
        Ok(())
    }

    /// The entry's kind: its serialized `kind` tag, or a custom entry's name.
    pub fn kind_name(&self) -> &str {
        match self {
            Self::MemoryStateStore { .. } => "memoryStateStore",
            Self::StateStore { .. } => "stateStore",
            Self::Processing { .. } => "processing",
            Self::SecretStore { .. } => "secretStore",
            Self::IdentityProvider { .. } => "identityProvider",
            Self::Configuration {} => "configuration",
            Self::SourceProgress { .. } => "sourceProgress",
            Self::OutputSnapshots(_) => "outputSnapshots",
            Self::Middleware {} => "middleware",
            Self::SourceTimeMergeStorage(_) => "sourceTimeMergeStorage",
            Self::Custom { name, .. } => name,
        }
    }
}
