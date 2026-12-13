// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Instance settings, defaults, pipes and connection policy.

use serde::{de, Deserialize, Deserializer, Serialize};

use super::{FailureScope, GapPolicy, Retention, Setting};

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
    /// Drain same-graph feedback before a whole-graph stop. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback_shutdown: Option<Setting<bool>>,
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
    /// Refuse to start without plugin query observations. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_plugin_query_observations: Option<Setting<bool>>,
    /// Source-to-reaction timing. Absent means off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled_branch_latency: Option<HandledBranchLatency>,
    /// A filter that selects which spans are recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_directives: Option<Setting<String>>,
    /// The links, and bytes of linked context, one span carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_limits: Option<LinkLimits>,
}

/// A telemetry profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum TelemetryProfileName {
    /// No telemetry.
    Off,
    /// Basic telemetry.
    Basic,
    /// Debug telemetry.
    Debug,
    /// Persistence telemetry.
    Persistence,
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

/// Source-to-reaction timing limits. `{}` turns timing on with the defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HandledBranchLatency {
    /// The most records kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_records: Option<Setting<u64>>,
    /// The most bytes kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<Setting<u64>>,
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
    /// The store of every component that names none. Default `memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<StorageDefault>,
    /// The identity provider of every component that takes credentials and
    /// names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Whether components start with the instance. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    /// The capacity of a pipe that names none. Default 32.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipe_capacity: Option<Setting<u64>>,
    /// The capacity of a bootstrap provider's pipe. Default `pipeCapacity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_pipe_capacity: Option<Setting<u64>>,
    /// Capabilities every pipe of the graph must have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pipe_requirements: Vec<PipeRequirement>,
    /// Limits of readers of current output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshots: Option<SnapshotDefaults>,
}

/// The default store: one name, or one per role section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StorageDefault {
    /// The store of every role.
    All(String),
    /// The store of each role section that names one.
    ByRole(RoleStorage),
}

impl<'de> Deserialize<'de> for StorageDefault {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = StorageDefault;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a store name or a store per role section")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(StorageDefault::All(value.to_owned()))
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                RoleStorage::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(StorageDefault::ByRole)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The default store of each role section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RoleStorage {
    /// The store of sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<String>,
    /// The store of bootstrap providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_providers: Option<String>,
    /// The store of transformers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transformers: Option<String>,
    /// The store of reactions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<String>,
    /// The store of services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub services: Option<String>,
}

/// A capability every pipe of the graph must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum PipeRequirement {
    /// FIFO for each producer stream.
    FifoPerStream,
    /// Inputs merged by event time and rank.
    RankedEventOrder,
    /// A full pipe makes the producer wait.
    Backpressure,
    /// An accepted entry survives a crash.
    DurableAcceptance,
    /// Delivered entries are acknowledged separately.
    ExplicitAcknowledgement,
    /// Retained entries can be read again.
    Replay,
    /// History is kept.
    RetainedHistory,
    /// Atomic delivery and acknowledgement.
    Transactions,
    /// Exactly-once delivery.
    ExactlyOnce,
}

/// Default limits of readers of current output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SnapshotDefaults {
    /// The most concurrent readers. Default 16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_readers: Option<Setting<u64>>,
    /// How long a read may take. Default 300000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<Setting<u64>>,
}

/// How one connection delivers. `kind` defaults to `bounded`; each kind
/// takes only its own settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PipeEntry {
    /// The pipe's kind. Default `bounded`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PipeKind>,
    /// The pipe's capacity. Default `defaults.pipeCapacity` for `bounded`
    /// and `broadcast`; required for `retained` and `qos`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<Setting<u64>>,
    /// `bounded`: also bound the queue by size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<Setting<u64>>,
    /// `broadcast`: what a receiver that falls behind does. Default `report`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lag_policy: Option<Setting<LagPolicy>>,
    /// `retained`, `qos`: the store that keeps the history; required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    /// `retained`, `qos`: what happens when full. Default `backpressure`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<Setting<Retention>>,
    /// `retained`, `qos`: what a receiver that needs a dropped entry does.
    /// Default `strict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_policy: Option<Setting<GapPolicy>>,
    /// `qos`: the largest entry accepted. Default 67108864.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entry_bytes: Option<Setting<u64>>,
    /// `qos`: the name the channel keeps a position for. Default the
    /// consumer's component ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscriber: Option<Setting<String>>,
    /// `qos`: where a new subscriber begins. Default `earliest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Setting<SubscriptionStart>>,
    /// `qos`: the producer publishes again after a restart without
    /// duplicating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<QosRecovery>,
}

/// A pipe's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum PipeKind {
    /// A queue in memory.
    Bounded,
    /// Drops the oldest when full.
    Broadcast,
    /// History kept in a store.
    Retained,
    /// A channel kept in a store, with a read position per subscriber.
    Qos,
}

/// What a broadcast receiver that falls behind does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum LagPolicy {
    /// The receiver fails, saying what it missed.
    Report,
    /// The loss is logged and counted.
    SkipWithNotification,
}

/// Where a new QoS subscriber begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SubscriptionStart {
    /// `earliest` or `latest`.
    Named(SubscriptionStartName),
    /// After a position.
    After(StartAfter),
}

/// A named start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum SubscriptionStartName {
    /// The oldest retained entry.
    Earliest,
    /// The next entry.
    Latest,
}

/// A start after a position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StartAfter {
    /// The position.
    pub after: u64,
}

impl<'de> Deserialize<'de> for SubscriptionStart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = SubscriptionStart;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("`earliest`, `latest` or `{after: <position>}`")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                SubscriptionStartName::deserialize(de::value::StrDeserializer::<E>::new(value))
                    .map(SubscriptionStart::Named)
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                StartAfter::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(SubscriptionStart::After)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// A QoS channel's replay recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct QosRecovery {
    /// Always `replay`.
    pub kind: QosRecoveryKind,
    /// The failure the receipts survive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_scope: Option<Setting<FailureScope>>,
    /// The receipts kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_capacity: Option<Setting<u64>>,
}

/// The kind of a QoS channel's recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum QosRecoveryKind {
    /// The producer publishes its outputs again.
    Replay,
}

/// A connection's behaviour. Every key is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PolicyEntry {
    /// How starting state travels, written literally. Default `stream`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_transfer: Option<StateTransfer>,
    /// What is kept for a subscriber while it subscribes. Default 1024
    /// envelopes and 16 MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_window: Option<BootstrapWindow>,
    /// The consumer cannot be created without the producer. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_for_creation: Option<Setting<bool>>,
    /// The connection must bind for the consumer to run. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_for_binding: Option<Setting<bool>>,
    /// The connection may be rebound while running. Default `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamically_replaceable: Option<Setting<bool>>,
    /// Rebind when the consumer is recreated. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebind_on_consumer_replace: Option<Setting<bool>>,
    /// Whether the producer must be running first. Default `requiresRunning`
    /// when the input supplies starting state, else `independent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<Setting<Activation>>,
    /// The producer's failure fails the consumer. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub propagate_failure: Option<Setting<bool>>,
    /// The consumer's failure stops the producer. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence_producer_on_failure: Option<Setting<bool>>,
    /// The connection may stay unbound. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan_permitted: Option<Setting<bool>>,
}

/// How starting state travels: `stream` or `{temporaryFile: {maxFileBytes}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StateTransfer {
    /// `stream`.
    Named(StateTransferName),
    /// Through a temporary file.
    TemporaryFile(TemporaryFileTransfer),
}

/// A named state transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum StateTransferName {
    /// Starting state travels on the stream.
    Stream,
}

/// Starting state through a temporary file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TemporaryFileTransfer {
    /// The file's limits.
    pub temporary_file: TemporaryFileLimits,
}

/// A temporary file's limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TemporaryFileLimits {
    /// The largest file.
    pub max_file_bytes: Setting<u64>,
}

impl<'de> Deserialize<'de> for StateTransfer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = StateTransfer;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("`stream` or `{temporaryFile: {maxFileBytes}}`")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                StateTransferName::deserialize(de::value::StrDeserializer::<E>::new(value))
                    .map(StateTransfer::Named)
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                TemporaryFileTransfer::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(StateTransfer::TemporaryFile)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// What is kept for a subscriber while it subscribes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BootstrapWindow {
    /// The most envelopes kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_envelopes: Option<Setting<u64>>,
    /// The most bytes kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<Setting<u64>>,
}

/// Whether the producer must be running before the consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Activation {
    /// The two start independently.
    Independent,
    /// The producer must be running first.
    RequiresRunning,
}
