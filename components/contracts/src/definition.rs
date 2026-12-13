// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph definition: one document that describes a whole DrasiLib graph.
//!
//! These are plain serializable types. Reading and writing YAML, substituting
//! parameters and compiling a definition into stored configuration belong to
//! DrasiLib. Field names are lowerCamelCase at every level, and an unknown key
//! is refused at every level except inside a `config` block, which the
//! plugin's own schema validates.
//!
//! With the `schema` feature the types also describe themselves as JSON
//! Schema ([`graph_definition_schema`]).

use std::collections::BTreeMap;

use serde::{de, Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::ComponentId;

mod entries;
mod markers;
#[cfg(feature = "schema")]
mod schema;
mod setting;
#[cfg(test)]
mod tests;

pub use entries::*;
pub use markers::*;
pub use setting::*;

/// The format version this release reads and writes.
pub const GRAPH_DEFINITION_VERSION: u32 = 1;

/// A plugin's own settings: an opaque object its published schema validates.
pub type PluginConfig = Map<String, Value>;

/// One YAML document that describes a whole DrasiLib graph.
///
/// The sections are in the order of the normal form. Component names are
/// the keys of the role sections and are unique across all of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = "Graph definition"))]
pub struct GraphDefinition {
    /// The format version; always 1.
    pub version: u32,
    /// The parameters `${param:NAME}` refers to. Their declarations are
    /// stored; the values of a run are given by the host at each start.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, ParameterDefinition>,
    /// Instance settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<InstanceSettings>,
    /// Graph-wide defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<Defaults>,
    /// Settings of the isolation groups components name in `isolation`. A
    /// group used but not declared here takes the defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub isolation: BTreeMap<String, IsolationGroup>,
    /// Named stores for component state. `memory` always exists.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub storage: BTreeMap<String, StoreEntry>,
    /// Named secret stores.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_stores: BTreeMap<String, SecretStoreEntry>,
    /// Named identity providers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub identity_providers: BTreeMap<String, IdentityProviderEntry>,
    /// Sources, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, ComponentEntry>,
    /// Bootstrap providers, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bootstrap_providers: BTreeMap<String, ComponentEntry>,
    /// Transformers, queries included, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transformers: BTreeMap<String, ComponentEntry>,
    /// Reactions, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reactions: BTreeMap<String, ComponentEntry>,
    /// Services, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, ComponentEntry>,
}

/// A role section of a definition. Each section is a role of
/// [`crate::ComponentRole`]. It serializes as its key in a definition
/// (`sources`, `bootstrapProviders`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoleSection {
    /// `sources`.
    Sources,
    /// `bootstrapProviders`.
    BootstrapProviders,
    /// `transformers`.
    Transformers,
    /// `reactions`.
    Reactions,
    /// `services`.
    Services,
}

impl RoleSection {
    /// Every role section, in the order of the normal form.
    pub const ALL: [Self; 5] = [
        Self::Sources,
        Self::BootstrapProviders,
        Self::Transformers,
        Self::Reactions,
        Self::Services,
    ];

    /// The section's key in a definition.
    pub fn key(self) -> &'static str {
        match self {
            Self::Sources => "sources",
            Self::BootstrapProviders => "bootstrapProviders",
            Self::Transformers => "transformers",
            Self::Reactions => "reactions",
            Self::Services => "services",
        }
    }

    /// The role the section holds.
    pub fn role(self) -> crate::ComponentRole {
        match self {
            Self::Sources => crate::ComponentRole::Source,
            Self::BootstrapProviders => crate::ComponentRole::BootstrapProvider,
            Self::Transformers => crate::ComponentRole::Transformer,
            Self::Reactions => crate::ComponentRole::Reaction,
            Self::Services => crate::ComponentRole::Service,
        }
    }

    /// The section that holds `role`.
    pub fn of(role: crate::ComponentRole) -> Self {
        match role {
            crate::ComponentRole::Source => Self::Sources,
            crate::ComponentRole::BootstrapProvider => Self::BootstrapProviders,
            crate::ComponentRole::Transformer => Self::Transformers,
            crate::ComponentRole::Reaction => Self::Reactions,
            crate::ComponentRole::Service => Self::Services,
        }
    }
}

/// The section that declares a store or provider. Serialized as its key in a
/// definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ProviderSection {
    /// `storage`.
    Storage,
    /// `secretStores`.
    SecretStores,
    /// `identityProviders`.
    IdentityProviders,
}

impl ProviderSection {
    /// The section's key in a definition.
    pub fn key(self) -> &'static str {
        match self {
            Self::Storage => "storage",
            Self::SecretStores => "secretStores",
            Self::IdentityProviders => "identityProviders",
        }
    }
}

impl GraphDefinition {
    /// An empty definition of the current format version.
    pub fn new() -> Self {
        Self {
            version: GRAPH_DEFINITION_VERSION,
            ..Self::default()
        }
    }

    /// The components of one role section.
    pub fn section(&self, section: RoleSection) -> &BTreeMap<String, ComponentEntry> {
        match section {
            RoleSection::Sources => &self.sources,
            RoleSection::BootstrapProviders => &self.bootstrap_providers,
            RoleSection::Transformers => &self.transformers,
            RoleSection::Reactions => &self.reactions,
            RoleSection::Services => &self.services,
        }
    }

    /// The components of one role section, for editing.
    pub fn section_mut(&mut self, section: RoleSection) -> &mut BTreeMap<String, ComponentEntry> {
        match section {
            RoleSection::Sources => &mut self.sources,
            RoleSection::BootstrapProviders => &mut self.bootstrap_providers,
            RoleSection::Transformers => &mut self.transformers,
            RoleSection::Reactions => &mut self.reactions,
            RoleSection::Services => &mut self.services,
        }
    }

    /// Every component with its section and name, in normal-form order.
    pub fn components(&self) -> impl Iterator<Item = (RoleSection, &String, &ComponentEntry)> {
        RoleSection::ALL.into_iter().flat_map(move |section| {
            self.section(section)
                .iter()
                .map(move |(name, entry)| (section, name, entry))
        })
    }
}

/// A parameter `${param:NAME}` refers to. Its value for a run is the one the
/// host gives, else the environment variable `env` names when it is set,
/// else `default`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ParameterDefinition {
    /// The value when neither the host nor `env` supplies one. A value read
    /// from `env` is converted to its type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// What the parameter means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// An environment variable to read when the host supplies no value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

/// One component: a plugin, or a component the program supplies
/// (`kind: application`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ComponentEntry {
    /// The registered factory kind, or `application`.
    pub kind: String,
    /// The factory's implementation version; required only when the host
    /// has more than one version of the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The component's UUID. One the instance does not already have needs
    /// `instance.allowExternalComponentIds`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub id: Option<ComponentId>,
    /// Free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The plugin's settings, validated by its published schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
    /// What the component reads, in rank order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputEntry>,
    /// Components that may send this one control notifications.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub control_inputs: Vec<String>,
    /// Where the component's starting state comes from. Default `inputs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<BootstrapEntry>,
    /// The store for the component's state. Default `defaults.storage`,
    /// else `memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    /// Whether output is published in the same commit as the component's
    /// state. Default `atomic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    /// An identity provider, or `none`. Default `defaults.identity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The durable journal for writes a source accepts from outside the graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<Admission>,
    /// Makes the component's current results readable through the API.
    /// Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<ResultsEntry>,
    /// Delivery tracking of a reaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// Readers of current output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshots: Option<SnapshotsEntry>,
    /// What must survive a failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoveryEntry>,
    /// Whether the component starts with the instance. Default
    /// `defaults.autoStart`, else `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    /// How the component takes events from its inputs. Default `arrival`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_merge: Option<InputMerge>,
    /// Output port to a fixed stream name. Default `<component id>/<port>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub streams: BTreeMap<String, String>,
    /// When an application reaction completes an input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Completion>,
    /// Whether the component waits until the components that read its
    /// output are ready before it produces. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_for_readers: Option<bool>,
    /// The isolation group the component runs in: a child DrasiLib instance
    /// in its own process, shared by every component of the group. Default:
    /// the instance itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
}

/// The settings of one isolation group: the child instance its components
/// run in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct IsolationGroup {
    /// Free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The kind word that declares a component, store or provider the program
/// supplies.
pub const APPLICATION_KIND: &str = "application";

/// The store that always exists.
pub const MEMORY_STORE: &str = "memory";

/// The value of `identity` that opts a component out of `defaults.identity`.
pub const NO_IDENTITY: &str = "none";

/// One entry of a component's `inputs`: `name`, `name.port` or a map.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum InputEntry {
    /// A producer, or `producer.port`.
    Name(String),
    /// A producer with settings.
    Map(InputSettings),
}

impl<'de> Deserialize<'de> for InputEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = InputEntry;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a producer name, `name.port`, or an input map")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(InputEntry::Name(value.to_owned()))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                InputSettings::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(InputEntry::Map)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// An input written as a map.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InputSettings {
    /// The producer's name.
    pub from: String,
    /// The producer's output port. Default its primary output port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// This component's input port. Default its primary input port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_port: Option<String>,
    /// The input's label. Default the producer's name, or `name.port` for
    /// a port other than the producer's primary one.
    #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether this input supplies starting state; overrides the
    /// component's `bootstrap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_state: Option<bool>,
    /// How the connection delivers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipe: Option<PipeEntry>,
    /// The consumer plugin's settings for this one input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
    /// The connection's behaviour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PolicyEntry>,
}

/// Where a component's starting state comes from.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BootstrapEntry {
    /// `inputs` or `none`.
    Mode(BootstrapMode),
    /// A bootstrap provider.
    Provider(BootstrapProvider),
}

/// `inputs`: each input supplies its current state; `none`: the component
/// starts empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum BootstrapMode {
    /// Each input supplies its current state, then its changes.
    Inputs,
    /// The component starts empty and follows changes.
    None,
}

/// A bootstrap provider that supplies starting state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BootstrapProvider {
    /// The provider's name under `bootstrapProviders`.
    pub provider: String,
    /// The connection from the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipe: Option<BootstrapPipe>,
}

/// The pipe from a bootstrap provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BootstrapPipe {
    /// The queue's capacity. Default `defaults.bootstrapPipeCapacity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Setting<u64>>,
}

impl<'de> Deserialize<'de> for BootstrapEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = BootstrapEntry;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("`inputs`, `none` or `{provider, pipe}`")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                BootstrapMode::deserialize(de::value::StrDeserializer::<E>::new(value))
                    .map(BootstrapEntry::Mode)
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                BootstrapProvider::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(BootstrapEntry::Provider)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Whether output is published in the same commit as the component's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Publication {
    /// In the same commit.
    Atomic,
    /// Separately.
    NonAtomic,
}

/// How a component with several inputs takes their events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum InputMerge {
    /// In the order they arrive.
    Arrival,
    /// Among the inputs with an event ready, the earliest event time.
    EventTime,
}

/// When an application reaction completes an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Completion {
    /// When the reaction accepts it.
    Accepted,
    /// When the reaction has handled it.
    Handled,
}

/// The failure a guarantee must survive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum FailureScope {
    /// A restart of the process.
    ProcessRestart,
    /// A loss of power.
    PowerLoss,
    /// A loss of the storage device.
    StorageLoss,
}

/// What happens when a durable channel is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Retention {
    /// The producer waits.
    Backpressure,
    /// The oldest entries are dropped.
    PruneOldest,
}

/// What a receiver that needs a dropped entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum GapPolicy {
    /// It fails.
    Strict,
    /// The loss is logged and counted.
    SkipWithNotification,
}

/// The durable journal of the writes a source accepts from outside the graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Admission {
    /// The store that holds the journal.
    pub storage: String,
    /// The journal's capacity. Default 10000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Setting<u64>>,
    /// What happens when the journal is full. Default `backpressure`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<Setting<Retention>>,
    /// The failure accepted writes survive. Default `processRestart`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_scope: Option<Setting<FailureScope>>,
    /// The most writers kept. Default 64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_producers: Option<Setting<u64>>,
    /// The receipts kept per writer. Default 128.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipts_per_producer: Option<Setting<u64>>,
    /// The largest entry accepted. Default 67108864.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entry_bytes: Option<Setting<u64>>,
}

/// `results`: `false`, `true` or settings. `true` is the settings with every
/// default.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ResultsEntry {
    /// Whether the results are served with every default.
    Enabled(bool),
    /// The results are served with these settings.
    Settings(ResultsSettings),
}

impl<'de> Deserialize<'de> for ResultsEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = ResultsEntry;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a boolean or a results map")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ResultsEntry::Enabled(value))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                ResultsSettings::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(ResultsEntry::Settings)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// How a component's current results are served.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ResultsSettings {
    /// The served ports. Default the primary output port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<String>,
    /// How long a read waits for the starting state. Default 300000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<Setting<u64>>,
    /// How subscribers are served. Default `channel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Setting<ResultsMode>>,
    /// The size of a subscriber's queue. Default 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Setting<u64>>,
}

/// How subscribers to a component's results are served.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ResultsMode {
    /// A queue per subscriber.
    Channel,
    /// One queue, many receivers.
    Broadcast,
}

/// A reaction's delivery tracking. Every setting is required.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Delivery {
    /// The failure recorded deliveries survive.
    pub failure_scope: Setting<FailureScope>,
    /// The most input streams tracked.
    pub max_streams: Setting<u64>,
    /// The receipts kept per stream.
    pub receipts_per_stream: Setting<u64>,
}

/// Readers of current output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SnapshotsEntry {
    /// The outputs the component may read, as `name` or `name.port`.
    /// Default the component's inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,
    /// The most concurrent readers. Default `defaults.snapshots.maxReaders`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_readers: Option<Setting<u64>>,
    /// How long a read may take. Default `defaults.snapshots.timeoutMs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<Setting<u64>>,
}

/// What must survive a failure.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RecoveryEntry {
    /// The failure to survive. Omitted means for the life of the process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_scope: Option<FailureScope>,
    /// The guarantees required.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guarantees: Vec<Guarantee>,
}

/// A recovery guarantee.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Guarantee {
    /// Accepted input survives.
    Acceptance,
    /// Input can be read again.
    Replay,
    /// Committed processing survives.
    CommittedProcessing,
    /// Published output survives.
    Publication,
    /// External effects are not repeated.
    ExternalEffects,
}

/// A store's entry: an index provider, `memory` or `application`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StoreEntry {
    /// An index provider kind, `memory` or `application`.
    pub kind: String,
    /// The provider's version, as for a component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Asks the host for a private, empty location removed at shutdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<bool>,
    /// The provider's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
}

/// A secret store's entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SecretStoreEntry {
    /// A secret store kind or `application`.
    pub kind: String,
    /// The provider's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The provider's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
}

/// An identity provider's entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct IdentityProviderEntry {
    /// An identity provider kind or `application`.
    pub kind: String,
    /// The provider's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The provider's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
    /// String properties fixed by the operator; they override properties
    /// that components supply.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, String>,
}

/// A step of a component that runs steps as one commit, at a position the
/// schema marks `x-drasi-nested: steps`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StepEntry {
    /// The step's name, unique in the list.
    pub name: String,
    /// The step's factory kind.
    pub kind: String,
    /// The factory's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The step's UUID, which selects its stored data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub id: Option<ComponentId>,
    /// The kind's settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
}

/// The JSON Schema of the graph definition format, without any plugin's
/// `config` schema.
#[cfg(feature = "schema")]
pub fn graph_definition_schema() -> Value {
    let generator = schemars::generate::SchemaSettings::draft07()
        .with_transform(schemars::transform::RecursiveTransform(
            optional_as_condition,
        ))
        .into_generator();
    generator
        .into_root_schema_for::<GraphDefinition>()
        .to_value()
}

/// The JSON Schema of one step entry ([`StepEntry`]), which a plugin's
/// `config` holds at a position marked `x-drasi-nested: steps`. A schema
/// that composes the plugins' `config` schemas with the format's types such
/// a position with it.
#[cfg(feature = "schema")]
pub fn step_entry_schema() -> Value {
    let generator = schemars::generate::SchemaSettings::draft07()
        .with_transform(schemars::transform::RecursiveTransform(
            optional_as_condition,
        ))
        .into_generator();
    let mut schema = generator.into_root_schema_for::<StepEntry>().to_value();
    if let Value::Object(members) = &mut schema {
        members.remove("$schema");
    }
    schema
}

/// Writes an optional value's `anyOf: [<schema>, null]` as `if null then
/// true else <schema>`, so that a problem inside the value is reported at its
/// own location instead of at the optional field.
#[cfg(feature = "schema")]
pub(crate) fn optional_as_condition(schema: &mut schemars::Schema) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    let null = serde_json::json!({"type": "null"});
    let other = match object.get("anyOf") {
        Some(Value::Array(options)) if options.len() == 2 && !object.contains_key("if") => {
            match options.iter().position(|option| *option == null) {
                Some(position) => options[1 - position].clone(),
                None => return,
            }
        }
        _ => return,
    };
    object.remove("anyOf");
    object.insert("if".into(), null);
    object.insert("then".into(), Value::Bool(true));
    object.insert("else".into(), other);
}

/// One structural problem of a definition document: its location as a JSON
/// pointer into the document, and what is wrong there.
#[cfg(feature = "schema")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureIssue {
    /// The JSON pointer of the offending value, for example
    /// `/transformers/late-orders/inputs/1`.
    pub pointer: String,
    /// What is wrong.
    pub message: String,
}

/// Checks a definition document against the format's schema and returns
/// every problem found, not only the first. An unknown key is reported at the
/// key itself.
#[cfg(feature = "schema")]
pub fn check_structure(document: &Value) -> Vec<StructureIssue> {
    static SCHEMA: std::sync::OnceLock<Result<jsonschema::JSONSchema, String>> =
        std::sync::OnceLock::new();
    let schema = SCHEMA.get_or_init(|| {
        jsonschema::JSONSchema::options()
            .with_draft(jsonschema::Draft::Draft7)
            .compile(&graph_definition_schema())
            .map_err(|error| error.to_string())
    });
    let schema = match schema {
        Ok(schema) => schema,
        Err(error) => {
            return vec![StructureIssue {
                pointer: String::new(),
                message: format!("the graph definition schema does not compile: {error}"),
            }]
        }
    };
    let Err(errors) = schema.validate(document) else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    for error in errors {
        let pointer = error.instance_path.to_string();
        match &error.kind {
            jsonschema::error::ValidationErrorKind::AdditionalProperties { unexpected } => {
                for key in unexpected {
                    issues.push(StructureIssue {
                        pointer: format!("{pointer}/{}", key.replace('~', "~0").replace('/', "~1")),
                        message: "unknown key".into(),
                    });
                }
            }
            _ => issues.push(StructureIssue {
                pointer,
                message: error.to_string(),
            }),
        }
    }
    issues.sort_by(|left, right| left.pointer.cmp(&right.pointer));
    issues.dedup();
    issues
}
