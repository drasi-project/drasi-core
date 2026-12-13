// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The schema markers a plugin's published configuration schema carries.
//!
//! A marker is a JSON Schema keyword at the position it describes:
//!
//! - [`DERIVED_KEYWORD`] (`x-drasi-derived`): a setting DrasiLib fills in from
//!   the graph. An author never writes it.
//! - [`REFERENCE_KEYWORD`] (`x-drasi-ref`): a position that names a component
//!   of the same graph. An author writes its name.
//! - [`NESTED_KEYWORD`] (`x-drasi-nested`): a position that holds step
//!   entries or a whole graph definition for another instance.
//! - [`LOCATION_KEYWORD`] (`x-drasi-location`): a store plugin's location
//!   setting. DrasiLib fills it for a `temporary` store, where an author never
//!   writes it.
//! - [`KEYS_KEYWORD`] (`x-drasi-keys`): an object whose keys select the
//!   component's inputs by label, such as a reaction's routes.

use serde::{Deserialize, Serialize};

/// The keyword that marks a derived setting.
pub const DERIVED_KEYWORD: &str = "x-drasi-derived";

/// The keyword that marks a position naming a component.
pub const REFERENCE_KEYWORD: &str = "x-drasi-ref";

/// The keyword that marks a position holding nested entries.
pub const NESTED_KEYWORD: &str = "x-drasi-nested";

/// The keyword, with the value `true`, that marks a store plugin's location
/// setting.
pub const LOCATION_KEYWORD: &str = "x-drasi-location";

/// The keyword, with the value `inputLabels`, that marks an object whose
/// keys select the component's inputs: each key is an input's label
/// ([`DerivedSetting::InputLabels`]) or the last dotted segment of one. A
/// definition whose key selects no input is refused at that key.
pub const KEYS_KEYWORD: &str = "x-drasi-keys";

/// A setting that exists only to tell a plugin what the graph already says.
/// DrasiLib fills it in; the set is closed, and a new kind needs a contracts
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum DerivedSetting {
    /// The stream name of the component's primary output port.
    Stream,
    /// One item per input, in order: the producer's ID and port, plus the
    /// input's own `config`.
    Inputs,
    /// A map from each input's label to its producer's ID and port.
    InputLabels,
    /// The stream name of each input, in order.
    InputStreams,
    /// Whether the component's bootstrap names a provider or any of its
    /// inputs supplies starting state.
    Bootstrap,
    /// Whether the component's store is volatile.
    Volatile,
    /// The component's publication: `atomic` or `nonAtomic`.
    Publication,
    /// The component's own ID.
    ComponentId,
    /// The ID of the instance.
    InstanceId,
    /// The ID of the graph.
    GraphId,
}

impl DerivedSetting {
    /// Every derived setting.
    pub const ALL: [Self; 10] = [
        Self::Stream,
        Self::Inputs,
        Self::InputLabels,
        Self::InputStreams,
        Self::Bootstrap,
        Self::Volatile,
        Self::Publication,
        Self::ComponentId,
        Self::InstanceId,
        Self::GraphId,
    ];

    /// The marker's value in a schema.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Inputs => "inputs",
            Self::InputLabels => "inputLabels",
            Self::InputStreams => "inputStreams",
            Self::Bootstrap => "bootstrap",
            Self::Volatile => "volatile",
            Self::Publication => "publication",
            Self::ComponentId => "componentId",
            Self::InstanceId => "instanceId",
            Self::GraphId => "graphId",
        }
    }

    /// The setting a marker's value names.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|setting| setting.as_str() == value)
    }
}

impl std::fmt::Display for DerivedSetting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What a position marked [`REFERENCE_KEYWORD`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ReferenceTarget {
    /// A component: the author writes its name and the stored value is its ID.
    Component,
    /// The namespace of a producer's records: the author writes `name` or
    /// `name.port`.
    Namespace,
}

impl ReferenceTarget {
    /// The marker's value in a schema.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Component => "component",
            Self::Namespace => "namespace",
        }
    }
}

/// The namespace the records of one output port carry, as its factory
/// declares it. A position marked `x-drasi-ref: namespace` that names the
/// port is filled from this declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordNamespace {
    /// The producer's own component ID.
    ComponentId,
    /// The port's output dataset (`dataset_namespace`).
    OutputDataset,
    /// The namespace each record arrives with; it cannot be named in advance.
    FromInput,
}

/// What a position marked [`NESTED_KEYWORD`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum NestedKind {
    /// A list of step entries ([`super::StepEntry`]).
    Steps,
    /// A whole graph definition for another instance, which that instance
    /// compiles.
    Definition,
}

impl NestedKind {
    /// The marker's value in a schema.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steps => "steps",
            Self::Definition => "definition",
        }
    }
}
