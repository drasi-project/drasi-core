// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Resource entries: the typed settings DrasiLib stores in a desired topology
//! for each declared resource. A host's resource resolver turns an entry into
//! a live resource; the backend implementations stay in the host. Every
//! resolver resolves the shared kinds it supports and refuses any other kind
//! by its name ([`ResourceEntry::kind_name`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::data::{ComponentId, PortId, ResourceId};
use crate::{ImplementationIdentity, QueryPublicationMode};

mod providers;
mod qos;
mod services;
#[cfg(test)]
mod tests;

pub use providers::{ProviderReference, ProviderSelector};
pub use qos::{QosChannelSettings, QosRecovery, QosRetention, SharedQos, DEFAULT_MAX_ENTRY_BYTES};
pub use services::{
    DeliveryReaction, OutputSnapshotSelector, OutputSnapshots, SourceTimeMergeStorage,
    SOURCE_TIME_MERGE_STORAGE,
};

/// The JSON Schema form of [`drasi_core_types::interface::FailureMode`].
#[cfg(feature = "schema")]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
enum FailureModeSchema {
    ProcessRestart,
    PowerLoss,
    StorageLoss,
}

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
    MemoryIndexes {
        /// Keep each element's history, which past-value functions need.
        #[serde(default, skip_serializing_if = "is_false")]
        enable_archive: bool,
    },
    /// A declared store: index storage from a named host provider or a
    /// provider factory the graph constructs.
    Indexes {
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
    /// single resource dependency, of role `IndexBackend`.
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
    Identity {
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
    /// A QoS channel.
    Qos {
        /// The channel's stream and retention settings.
        channel: QosChannelSettings,
        /// The host index provider instance that stores a durable channel.
        /// Without one, a durable channel is stored in the entry's single
        /// resource dependency, a store of role `IndexBackend`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        /// Client admission or output replay receipts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery: Option<QosRecovery>,
    },
    /// A component's saved input positions.
    SourceProgress {
        /// The component whose input positions are saved.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
        /// The component's index resource, which is the entry's only
        /// dependency and decides its durability.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        indexes: ResourceId,
    },
    /// Delivery tracking for a reaction.
    DeliveryReaction(DeliveryReaction),
    /// Readers of current output.
    OutputSnapshots(OutputSnapshots),
    /// The catalog of query results.
    QueryCatalog {},
    /// The middleware registry.
    Middleware {},
    /// The transactional transformer registry.
    TransactionalTransformers {},
    /// A time merge's durable buffer.
    SourceTimeMergeStorage(SourceTimeMergeStorage),
    /// The history a `retained` pipe keeps. A durable history is stored in
    /// the entry's single resource dependency, a store of role
    /// `IndexBackend`; a volatile one is kept in memory and has none.
    RetainedHistory {
        /// The number of entries kept.
        capacity: std::num::NonZeroUsize,
        /// What the history does when it is full.
        retention: QosRetention,
        /// Whether the history is kept in a durable store.
        durable: bool,
    },
    /// The graph's own inspector. DrasiLib resolves this kind itself.
    Inspection {},
    /// The instance's journal of configuration changes. DrasiLib resolves
    /// this kind itself.
    ConfigurationJournal {},
    /// The current results and kept output of a port with query reads.
    /// DrasiLib resolves this kind itself.
    QueryRecovery {
        /// The component whose output is read.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
        /// The output port.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        port: PortId,
    },
    /// The position a reaction has handled. Its store is the entry's single
    /// resource dependency, of role `IndexBackend`.
    DeliveryProgress {
        /// The reaction whose progress is kept.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
    },
    /// A component's queue of scheduled work. DrasiLib resolves this kind
    /// itself.
    Scheduling {
        /// The component whose scheduled work is queued.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
    },
    /// The host's ability to run child instances.
    ChildSupervisor {},
    /// Storage shared by a producer and its QoS journals in one transaction
    /// group, from a named host index provider.
    SharedStorage {
        /// The host index provider instance.
        provider: String,
        /// The producer that owns the group.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
    },
    /// A QoS journal in a shared storage group.
    SharedQos(SharedQos),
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
            Self::MemoryIndexes { .. } => "memoryIndexes",
            Self::Indexes { .. } => "indexes",
            Self::Processing { .. } => "processing",
            Self::SecretStore { .. } => "secretStore",
            Self::Identity { .. } => "identity",
            Self::Configuration {} => "configuration",
            Self::Qos { .. } => "qos",
            Self::SourceProgress { .. } => "sourceProgress",
            Self::DeliveryReaction(_) => "deliveryReaction",
            Self::OutputSnapshots(_) => "outputSnapshots",
            Self::QueryCatalog {} => "queryCatalog",
            Self::Middleware {} => "middleware",
            Self::TransactionalTransformers {} => "transactionalTransformers",
            Self::SourceTimeMergeStorage(_) => "sourceTimeMergeStorage",
            Self::RetainedHistory { .. } => "retainedHistory",
            Self::Inspection {} => "inspection",
            Self::ConfigurationJournal {} => "configurationJournal",
            Self::QueryRecovery { .. } => "queryRecovery",
            Self::DeliveryProgress { .. } => "deliveryProgress",
            Self::Scheduling { .. } => "scheduling",
            Self::ChildSupervisor {} => "childSupervisor",
            Self::SharedStorage { .. } => "sharedStorage",
            Self::SharedQos(_) => "sharedQos",
            Self::Custom { name, .. } => name,
        }
    }

    /// Whether the entry describes an object only DrasiLib has, which
    /// DrasiLib resolves itself and never passes to a host's resolver.
    pub fn resolved_by_drasi_lib(&self) -> bool {
        matches!(
            self,
            Self::Inspection {}
                | Self::ConfigurationJournal {}
                | Self::QueryRecovery { .. }
                | Self::Scheduling { .. }
        )
    }
}
