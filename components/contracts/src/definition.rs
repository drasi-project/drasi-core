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
#[cfg(feature = "component-contract")]
mod object;
mod removed;
#[cfg(feature = "schema")]
mod schema;
mod setting;
#[cfg(test)]
mod tests;
mod written;

pub use entries::*;
pub use markers::*;
#[cfg(feature = "component-contract")]
pub use object::*;
pub use removed::*;
pub use setting::*;
pub use written::*;

/// The format version this release reads and writes.
pub const GRAPH_DEFINITION_VERSION: u32 = 1;

/// A plugin's own settings: an opaque object its published schema validates.
pub type PluginConfig = Map<String, Value>;

/// One YAML document that describes a whole DrasiLib graph.
///
/// The sections are in the order of the normal form. `graph` is one choice for
/// the whole graph, and no component says anything about it. Component names
/// are the keys of the role sections and are unique across all of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = "Graph definition"))]
pub struct GraphDefinition {
    /// The format version; always 1.
    pub version: u32,
    /// The one choice for the whole graph: whether it logs the data that
    /// flows. Default a memory graph, which logs none of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphEntry>,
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
    pub state_stores: BTreeMap<String, StoreEntry>,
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
    /// Continuous models, Continuous Queries included, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub continuous_models: BTreeMap<String, ComponentEntry>,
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
    /// `continuousModels`.
    ContinuousModels,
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
        Self::ContinuousModels,
        Self::Reactions,
        Self::Services,
    ];

    /// The section's key in a definition.
    pub fn key(self) -> &'static str {
        match self {
            Self::Sources => "sources",
            Self::BootstrapProviders => "bootstrapProviders",
            Self::ContinuousModels => "continuousModels",
            Self::Reactions => "reactions",
            Self::Services => "services",
        }
    }

    /// The role the section holds.
    pub fn role(self) -> crate::ComponentRole {
        match self {
            Self::Sources => crate::ComponentRole::Source,
            Self::BootstrapProviders => crate::ComponentRole::BootstrapProvider,
            Self::ContinuousModels => crate::ComponentRole::ContinuousModel,
            Self::Reactions => crate::ComponentRole::Reaction,
            Self::Services => crate::ComponentRole::Service,
        }
    }

    /// The section that holds `role`.
    pub fn of(role: crate::ComponentRole) -> Self {
        match role {
            crate::ComponentRole::Source => Self::Sources,
            crate::ComponentRole::BootstrapProvider => Self::BootstrapProviders,
            crate::ComponentRole::ContinuousModel => Self::ContinuousModels,
            crate::ComponentRole::Reaction => Self::Reactions,
            crate::ComponentRole::Service => Self::Services,
        }
    }
}

pub use crate::ResourceRole;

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
            RoleSection::ContinuousModels => &self.continuous_models,
            RoleSection::Reactions => &self.reactions,
            RoleSection::Services => &self.services,
        }
    }

    /// The components of one role section, for editing.
    pub fn section_mut(&mut self, section: RoleSection) -> &mut BTreeMap<String, ComponentEntry> {
        match section {
            RoleSection::Sources => &mut self.sources,
            RoleSection::BootstrapProviders => &mut self.bootstrap_providers,
            RoleSection::ContinuousModels => &mut self.continuous_models,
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

/// One component: a plugin, or a component the program supplies (a kind
/// `drasi.<role>/application`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ComponentEntry {
    /// The kind, `<publisher>.<role>/<name>`: a registered factory's, or
    /// `drasi.<role>/application` for a component the program supplies.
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
    /// Where the component's starting state comes from. Default `inputs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<BootstrapEntry>,
    /// The state store for the component's state. Default
    /// `defaults.stateStore`, else `memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_store: Option<String>,
    /// An identity provider, or `none`. Default `defaults.identity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Whether the component starts with the instance. Default
    /// `defaults.autoStart`, else `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    /// The settings of the component's ports, by the name of the port.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<String, PortEntry>,
    /// How long, in milliseconds, the component waits for an input that lags, to take
    /// the records of its inputs in the order of their time. Default
    /// `defaults.reorderWindowMs`, else 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reorder_window_ms: Option<u64>,
    /// The isolation group the component runs in: a child DrasiLib instance
    /// in its own process, shared by every component of the group. Default:
    /// the instance itself. A logged graph, which runs in one process, takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
}

/// The settings of one port of a component.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PortEntry {
    /// The most records that the buffer of an output port holds, for all its
    /// readers. A reader that has not read the oldest record when a new one comes
    /// loses its place. Default `defaults.buffer`, else 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer: Option<u64>,
    /// What changes a record at the port, in this order. At an output port that is
    /// before the check against the schema, and every reader gets the result. At an
    /// input port only this component gets it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transforms: Vec<TransformEntry>,
    /// What an output port carries, after its transforms. It takes the place of the
    /// schema in the code of the component. With transforms and without this, the
    /// records are not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<PortSchemaEntry>,
}

/// One transform of a port.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TransformEntry {
    /// `decoder`, `jq`, `map`, `parseJson`, `promote`, `relabel` or `unwind`. `jq` is
    /// only in a build with the feature `jq`, and `unwind` only at an input port.
    pub kind: String,
    /// The settings of the transform. They take no reference.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub config: serde_json::Map<String, serde_json::Value>,
}

/// What an output port carries: one form for each label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(
    any(feature = "schema", feature = "component-contract"),
    derive(schemars::JsonSchema),
    schemars(rename = "Schemas", inline)
)]
pub struct PortSchemaEntry {
    /// The nodes, one for each label.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<ItemSchemaEntry>,
    /// The relations, one for each label.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<RelationSchemaEntry>,
    /// The rows. All rows of a port have one label.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<ItemSchemaEntry>,
}

/// The nodes or the rows with one label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(
    any(feature = "schema", feature = "component-contract"),
    derive(schemars::JsonSchema),
    schemars(inline)
)]
pub struct ItemSchemaEntry {
    /// The label.
    pub label: String,
    /// The properties that are known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<PropertySchemaEntry>,
}

/// The relations with one label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(
    any(feature = "schema", feature = "component-contract"),
    derive(schemars::JsonSchema),
    schemars(inline)
)]
pub struct RelationSchemaEntry {
    /// The label.
    pub label: String,
    /// The label of the node that it goes from, when it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The label of the node that it goes to, when it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The properties that are known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<PropertySchemaEntry>,
}

/// One property of an item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(
    any(feature = "schema", feature = "component-contract"),
    derive(schemars::JsonSchema),
    schemars(inline)
)]
pub struct PropertySchemaEntry {
    /// The name.
    pub name: String,
    /// The type of the value, when it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        any(feature = "schema", feature = "component-contract"),
        schemars(with = "Option<PropertyTypeName>")
    )]
    pub data_type: Option<drasi_core_types::schema::PropertyType>,
    /// What the property is, for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The names of the types of a property, for the JSON schema.
#[cfg(any(feature = "schema", feature = "component-contract"))]
#[derive(schemars::JsonSchema)]
#[schemars(rename_all = "lowercase", inline)]
#[allow(dead_code, reason = "only its JSON schema is used")]
enum PropertyTypeName {
    String,
    Integer,
    Float,
    Boolean,
    Timestamp,
    Json,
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

pub use crate::component::kind::{is_application_kind, MEMORY_STATE_STORE_KIND};

/// The name of the store that always exists. Its kind is
/// [`MEMORY_STATE_STORE_KIND`].
pub const MEMORY_STORE: &str = "memory";

/// The value of `identity` that opts a component out of `defaults.identity`.
pub const NO_IDENTITY: &str = "none";

/// One entry of a component's `inputs`: the name of a producer, or a map.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum InputEntry {
    /// The name of a producer, dots included.
    Name(String),
    /// A producer with settings.
    Map(InputSettings),
}

impl InputEntry {
    /// The name of the producer.
    pub fn from(&self) -> &str {
        match self {
            Self::Name(name) => name,
            Self::Map(settings) => &settings.from,
        }
    }

    /// The name of the producer, to change it.
    pub fn from_mut(&mut self) -> &mut String {
        match self {
            Self::Name(name) => name,
            Self::Map(settings) => &mut settings.from,
        }
    }

    /// The input as a map writes it.
    pub fn settings(&self) -> InputSettings {
        match self {
            Self::Name(name) => InputSettings {
                from: name.clone(),
                ..InputSettings::default()
            },
            Self::Map(settings) => settings.clone(),
        }
    }
}

impl<'de> Deserialize<'de> for InputEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = InputEntry;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("the name of a producer, or an input map")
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
    /// The subscriber plugin's settings for this one input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<PluginConfig>,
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
}

impl<'de> Deserialize<'de> for BootstrapEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = BootstrapEntry;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("`inputs`, `none` or `{provider}`")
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

/// A store's entry: a state store, `memory` or `application`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StoreEntry {
    /// A state store kind, `memory` or `application`.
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
    /// `/continuousModels/late-orders/inputs/1`.
    pub pointer: String,
    /// What is wrong.
    pub message: String,
}

/// Checks a definition document against the format's schema and returns
/// every problem found, not only the first. An unknown key is reported at the
/// key itself, and one that the format had before says what to write now.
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
                    let key = key.replace('~', "~0").replace('/', "~1");
                    let at = format!("{pointer}/{key}");
                    issues.push(StructureIssue {
                        message: removed::unknown_key(&at),
                        pointer: at,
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
