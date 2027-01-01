// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The choice for the whole graph, instance settings and defaults.

use serde::{de, Deserialize, Deserializer, Serialize};

use super::Setting;

/// `graph`: whether the graph logs the data that flows. It is one choice for
/// the whole graph, not one for each component. None of its keys takes a
/// `${...}` reference.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GraphEntry {
    /// `memory` or `logged`.
    pub kind: GraphKind,
    /// The state store that has the log and the data of every component.
    /// A logged graph needs it, and a memory graph takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_store: Option<String>,
    /// How many steps the store of a logged graph may be behind the graph.
    /// Default 0: every step is stored as it happens. A memory graph takes
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_behind: Option<u64>,
}

/// The two kinds of graph.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum GraphKind {
    /// A memory graph: it stores none of the data that flows. A component can
    /// still keep its state in a store.
    #[default]
    Memory,
    /// A logged graph: it stores all of the data that flows, and the data of
    /// every component, in one store.
    Logged,
}

/// Instance settings. An omitted setting takes the value shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InstanceSettings {
    /// The instance's ID, read only when the builder sets none. Default
    /// `drasi-lib`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Accept component IDs the instance did not assign. Fixed at seeding.
    /// Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_external_component_ids: Option<bool>,
    /// Per-component activation deadline. Default 300000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_timeout_ms: Option<Setting<u64>>,
    /// Overall startup deadline. Default 600000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_ms: Option<Setting<u64>>,
    /// Overall stop deadline. Default 60000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown_timeout_ms: Option<Setting<u64>>,
    /// Per-component construction deadline. Default 5000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub construction_timeout_ms: Option<Setting<u64>>,
    /// Per-resource construction deadline. Default 30000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_construction_timeout_ms: Option<Setting<u64>>,
    /// Per-owner cleanup deadline. Default 5000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_timeout_ms: Option<Setting<u64>>,
    /// How many times the graph tries a component that failed again by
    /// itself; `0` for never. Default 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_limit: Option<Setting<u32>>,
    /// The time limit of an all-or-nothing change that names none, from its
    /// acceptance. Default 60000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_time_limit_ms: Option<Setting<u64>>,
    /// DrasiLib's own telemetry settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<TelemetryEntry>,
}

/// DrasiLib's own telemetry settings. Where traces and metrics are sent is
/// the host's choice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TelemetryEntry {
    /// Default `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Setting<TelemetryProfileName>>,
    /// Tracing on, within the profile. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracing: Option<Setting<bool>>,
    /// Metrics on, within the profile. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Setting<bool>>,
    /// Substrings; a metric whose name contains one is excluded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_metrics: Vec<Setting<String>>,
    /// Which traces are recorded. Default `always`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling: Option<Setting<Sampling>>,
    /// Refuse to start without distributed tracing. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_distributed_tracing: Option<Setting<bool>>,
    /// Refuse to start without plugin metrics. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_plugin_metrics: Option<Setting<bool>>,
    /// A filter that selects which spans are recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_directives: Option<Setting<String>>,
    /// The links, and bytes of linked context, one span carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_limits: Option<LinkLimits>,
}

/// A telemetry profile. `off` is no telemetry, `basic` has every metric and
/// most spans, and `debug` has the spans inside a step too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "schema",
    derive(schemars::JsonSchema),
    schemars(transform = super::schema::as_one_list)
)]
pub enum TelemetryProfileName {
    /// No telemetry.
    Off,
    /// Basic telemetry.
    Basic,
    /// Debug telemetry.
    Debug,
}

/// Root trace sampling: `always`, `never`, or a fraction from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Sampling {
    /// `always` or `never`.
    Named(SamplingName),
    /// A fraction of root traces.
    Fraction(f64),
}

/// A named sampling rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum SamplingName {
    /// Every root trace.
    Always,
    /// No root trace.
    Never,
}

impl<'de> Deserialize<'de> for Sampling {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Sampling;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("`always`, `never` or a fraction from 0 to 1")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                SamplingName::deserialize(de::value::StrDeserializer::<E>::new(value))
                    .map(Sampling::Named)
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(Sampling::Fraction(value))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(Sampling::Fraction(value as f64))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(Sampling::Fraction(value as f64))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Span link limits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LinkLimits {
    /// The most links one span carries. Default 128.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_links: Option<Setting<u64>>,
    /// The most bytes of linked context one span carries. Default 65536.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<Setting<u64>>,
}

/// Graph-wide defaults. They are stored, so components added later get them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Defaults {
    /// The state store of every component that names none. Default
    /// `memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_store: Option<StateStoreDefault>,
    /// The identity provider of every component that takes credentials and
    /// names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Whether components start with the instance. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    /// The size of the buffer of an output port that names none, in records.
    /// Default 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer: Option<u64>,
    /// The `reorderWindowMs` of a component with inputs that names none. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reorder_window_ms: Option<u64>,
}

/// The default store: one name, or one per role section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StateStoreDefault {
    /// The store of every role.
    All(String),
    /// The store of each role section that names one.
    ByRole(StateStoreByRole),
}

impl<'de> Deserialize<'de> for StateStoreDefault {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = StateStoreDefault;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a store name or a store per role section")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(StateStoreDefault::All(value.to_owned()))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                StateStoreByRole::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(StateStoreDefault::ByRole)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The default store of each role section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StateStoreByRole {
    /// The store of sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<String>,
    /// The store of bootstrap providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_providers: Option<String>,
    /// The store of continuous models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuous_models: Option<String>,
    /// The store of reactions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<String>,
    /// The store of services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub services: Option<String>,
}
