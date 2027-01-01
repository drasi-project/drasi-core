// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    MetricKind, MetricRegistration, MetricUnit, Result, TelemetryError, TelemetryScope,
    TraceContext,
};
use serde::{
    de::{DeserializeOwned, Error, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use std::{collections::BTreeSet, fmt, marker::PhantomData};

/// The largest encoded telemetry record, in bytes.
pub const MAX_TELEMETRY_RECORD_BYTES: usize = 64 * 1024;
/// The longest telemetry text value (log message, string attribute), in bytes.
pub const MAX_TELEMETRY_TEXT_BYTES: usize = 4096;
/// The most attributes on one record, span event or link.
pub const MAX_TELEMETRY_ATTRIBUTES: usize = 64;
/// The most events on one span.
pub const MAX_TELEMETRY_EVENTS: usize = 32;
/// The most links on one span.
pub const MAX_TELEMETRY_LINKS: usize = 32;
/// The largest allowed [`TelemetryLimits::open_spans`].
pub const MAX_PLUGIN_OPEN_SPANS: usize = 4096;
/// The largest allowed [`TelemetryLimits::bindings`].
pub const MAX_PLUGIN_BINDINGS: usize = 1024;
/// The longest [`PluginTelemetryConfig::plugin_kind`], in bytes.
pub const MAX_PLUGIN_KIND_BYTES: usize = 128;

/// The bounds of a plugin's telemetry buffers and handles.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TelemetryLimits {
    /// The most records buffered at once.
    pub records: usize,
    /// The most encoded bytes buffered at once; at least `record_bytes`.
    pub bytes: usize,
    /// The largest encoded record, at most [`MAX_TELEMETRY_RECORD_BYTES`].
    pub record_bytes: usize,
    /// The most spans open at once, at most [`MAX_PLUGIN_OPEN_SPANS`].
    pub open_spans: usize,
    /// The most registered metric handles.
    pub metric_handles: usize,
    /// The most telemetry scope bindings, at most [`MAX_PLUGIN_BINDINGS`].
    pub bindings: usize,
}

impl Default for TelemetryLimits {
    fn default() -> Self {
        Self {
            records: 1024,
            bytes: 16 * 1024 * 1024,
            record_bytes: MAX_TELEMETRY_RECORD_BYTES,
            open_spans: 256,
            metric_handles: 256,
            bindings: 256,
        }
    }
}

impl TelemetryLimits {
    /// Returns the limits if every bound is nonzero and within its maximum.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] otherwise.
    pub fn validate(self) -> Result<Self> {
        if [
            self.records,
            self.bytes,
            self.record_bytes,
            self.open_spans,
            self.metric_handles,
            self.bindings,
        ]
        .contains(&0)
            || self.bytes < self.record_bytes
            || self.record_bytes > MAX_TELEMETRY_RECORD_BYTES
            || self.open_spans > MAX_PLUGIN_OPEN_SPANS
            || self.bindings > MAX_PLUGIN_BINDINGS
            || self.metric_handles > 16_384
        {
            return Err(TelemetryError::Invalid(
                "invalid bounded telemetry limits".into(),
            ));
        }
        Ok(self)
    }
}

/// The Host's answer to one submitted telemetry record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u32)]
pub enum TelemetrySubmission {
    /// The record was accepted.
    Accepted = 0,
    /// The Host's buffer is full; the record was dropped.
    Full = 1,
    /// The record was invalid; it was dropped.
    Invalid = 2,
    /// The telemetry binding is closed.
    Closed = 3,
}

impl TryFrom<u32> for TelemetrySubmission {
    type Error = TelemetryError;

    fn try_from(value: u32) -> Result<Self> {
        match value {
            0 => Ok(Self::Accepted),
            1 => Ok(Self::Full),
            2 => Ok(Self::Invalid),
            3 => Ok(Self::Closed),
            _ => Err(TelemetryError::Invalid(
                "unknown telemetry submission outcome".into(),
            )),
        }
    }
}

/// The value of a telemetry attribute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TelemetryAttribute {
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    I64(i64),
    /// A finite floating-point number.
    F64(f64),
    /// A bounded string.
    String(#[serde(deserialize_with = "text")] String),
}

/// Named telemetry attributes, with unique, unreserved names.
pub type TelemetryAttributes = Vec<(String, TelemetryAttribute)>;

/// The status of a completed span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TelemetrySpanStatus {
    /// No status was set.
    Unset,
    /// The operation succeeded.
    Ok,
    /// The operation failed.
    Error,
}

/// A link from a span to another span's context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetrySpanLink {
    /// The linked span's context.
    pub context: TraceContext,
    /// The link's attributes.
    #[serde(deserialize_with = "attributes")]
    pub attributes: TelemetryAttributes,
}

/// A timestamped event within a span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetrySpanEvent {
    /// The event's name.
    #[serde(deserialize_with = "text")]
    pub name: String,
    /// When the event happened, in nanoseconds since the Unix epoch; within the
    /// span.
    pub time_unix_ns: u64,
    /// The event's attributes.
    #[serde(deserialize_with = "attributes")]
    pub attributes: TelemetryAttributes,
}

/// A finished span a plugin submits to the Host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletedSpan {
    /// The span's nonempty name.
    #[serde(deserialize_with = "text")]
    pub name: String,
    /// The span's target (module path).
    #[serde(deserialize_with = "text")]
    pub target: String,
    /// The span's own trace context.
    pub context: TraceContext,
    /// The parent span's ID, or `None` for a root span.
    pub parent_span_id: Option<[u8; 8]>,
    /// The span's links.
    #[serde(deserialize_with = "links")]
    pub links: Vec<TelemetrySpanLink>,
    /// When the span started, in nanoseconds since the Unix epoch.
    pub start_time_unix_ns: u64,
    /// When the span ended, in nanoseconds since the Unix epoch.
    pub end_time_unix_ns: u64,
    /// The span's status.
    pub status: TelemetrySpanStatus,
    /// The span's attributes.
    #[serde(deserialize_with = "attributes")]
    pub attributes: TelemetryAttributes,
    /// The span's events.
    #[serde(deserialize_with = "events")]
    pub events: Vec<TelemetrySpanEvent>,
}

/// The level of a log record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TelemetryLogLevel {
    /// Trace detail.
    Trace,
    /// Debug detail.
    Debug,
    /// Information.
    Info,
    /// A warning.
    Warn,
    /// An error.
    Error,
}

/// A log record a plugin submits to the Host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryLogRecord {
    /// When the record was made, in nanoseconds since the Unix epoch.
    pub time_unix_ns: u64,
    /// The record's level.
    pub level: TelemetryLogLevel,
    /// The record's target (module path).
    #[serde(deserialize_with = "text")]
    pub target: String,
    /// The message.
    #[serde(deserialize_with = "text")]
    pub message: String,
    /// The record's attributes.
    #[serde(deserialize_with = "attributes")]
    pub attributes: TelemetryAttributes,
    /// The trace context the record was made in, if any.
    pub context: Option<TraceContext>,
}

/// A plugin's request for the Host's sampling decision on a new root span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootSpanRequest {
    /// The new trace's nonzero ID.
    pub trace_id: [u8; 16],
    /// The span's nonempty name.
    #[serde(deserialize_with = "text")]
    pub name: String,
    /// The span's target (module path).
    #[serde(deserialize_with = "text")]
    pub target: String,
    /// The span's attributes.
    #[serde(deserialize_with = "attributes")]
    pub attributes: TelemetryAttributes,
    /// The span's links.
    #[serde(deserialize_with = "links")]
    pub links: Vec<TelemetrySpanLink>,
}

/// The Host's sampling decision for a new root span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootSpanDecision {
    /// Whether the span is sampled.
    pub sampled: bool,
    /// The W3C trace state to start the trace with, if any.
    pub trace_state: Option<String>,
}

/// How a plugin samples root spans it starts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PluginRootSampling {
    /// Samples every root span.
    Always,
    /// Samples no root span.
    Never,
    /// Samples this fraction of root spans.
    Ratio(f64),
}

/// The telemetry configuration the Host gives a plugin component.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginTelemetryConfig {
    /// The component the telemetry belongs to.
    pub scope: TelemetryScope,
    /// The component's generation.
    pub generation: u64,
    /// The component's factory kind, used in plugin metric names.
    #[serde(deserialize_with = "text")]
    pub plugin_kind: String,
    /// Whether the plugin submits spans.
    pub tracing: bool,
    /// Whether the plugin records metrics.
    pub metrics: bool,
    /// Whether the plugin must support plugin metrics.
    pub plugin_metrics_required: bool,
    /// Whether the plugin must support query observations.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plugin_query_observations_required: bool,
    /// The `tracing` filter directives for spans.
    #[serde(deserialize_with = "text")]
    pub trace_directives: String,
    /// The filter directives for log records.
    #[serde(deserialize_with = "text")]
    pub log_directives: String,
    /// Substrings of full metric names to leave unrecorded.
    #[serde(deserialize_with = "exclusions")]
    pub metric_exclusions: Vec<String>,
    /// How the plugin samples root spans.
    pub sampling: PluginRootSampling,
    /// The bounds of the plugin's telemetry buffers.
    pub limits: TelemetryLimits,
}

/// The telemetry configuration and parent context for one plugin call.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginTelemetryScope {
    /// The telemetry configuration.
    pub config: PluginTelemetryConfig,
    /// The parent trace context, if any.
    pub context: Option<TraceContext>,
}

impl TelemetryRecord for PluginTelemetryScope {
    fn validate(&self) -> Result<()> {
        self.config.validate()
    }
}

impl PluginTelemetryConfig {
    /// Returns whether metrics are on and the full name
    /// `drasi.plugin.<plugin_kind>.<leaf>` contains no excluded substring.
    pub fn allows_metric(&self, leaf: &str) -> bool {
        self.metrics
            && !self
                .metric_exclusions
                .iter()
                .any(|part| format!("drasi.plugin.{}.{}", self.plugin_kind, leaf).contains(part))
    }
}

/// A plugin's request to register a metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMetricRegistration {
    /// The last segment of the metric name, `drasi.plugin.<plugin_kind>.<leaf>`.
    #[serde(deserialize_with = "text")]
    pub leaf: String,
    /// The metric's kind.
    pub kind: MetricKind,
    /// The metric's unit.
    pub unit: MetricUnit,
    /// A description of the metric.
    #[serde(deserialize_with = "text")]
    pub description: String,
    /// The metric's fixed labels.
    #[serde(deserialize_with = "labels")]
    pub labels: Vec<(String, String)>,
}

/// The Host's handle for a registered plugin metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PluginMetricHandle(pub u64);

/// One update of a registered plugin metric.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PluginMetricUpdate {
    /// Adds to a counter.
    CounterIncrement {
        /// The metric.
        handle: PluginMetricHandle,
        /// The amount to add.
        value: u64,
    },
    /// Sets a counter to an observed total.
    CounterAbsolute {
        /// The metric.
        handle: PluginMetricHandle,
        /// The total.
        value: u64,
    },
    /// Sets a gauge.
    GaugeSet {
        /// The metric.
        handle: PluginMetricHandle,
        /// The new value.
        value: f64,
    },
    /// Increases a gauge.
    GaugeIncrement {
        /// The metric.
        handle: PluginMetricHandle,
        /// The amount to add.
        value: f64,
    },
    /// Decreases a gauge.
    GaugeDecrement {
        /// The metric.
        handle: PluginMetricHandle,
        /// The amount to subtract.
        value: f64,
    },
    /// Records a histogram sample.
    HistogramRecord {
        /// The metric.
        handle: PluginMetricHandle,
        /// The sample.
        value: f64,
    },
}

impl PluginMetricUpdate {
    /// Returns the updated metric's handle.
    pub fn handle(self) -> PluginMetricHandle {
        match self {
            Self::CounterIncrement { handle, .. }
            | Self::CounterAbsolute { handle, .. }
            | Self::GaugeSet { handle, .. }
            | Self::GaugeIncrement { handle, .. }
            | Self::GaugeDecrement { handle, .. }
            | Self::HistogramRecord { handle, .. } => handle,
        }
    }
}

/// A telemetry record that crosses the plugin boundary as bounded MessagePack.
pub trait TelemetryRecord: Serialize + DeserializeOwned {
    /// Checks the record's bounds and invariants.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] describing the first violation.
    fn validate(&self) -> Result<()>;
}

/// Validates and encodes a record, bounded by `limit` and
/// [`MAX_TELEMETRY_RECORD_BYTES`].
///
/// # Errors
///
/// Returns a [`TelemetryError`] for an invalid or oversized record.
pub fn encode_telemetry<T: TelemetryRecord>(value: &T, limit: usize) -> Result<Vec<u8>> {
    value.validate()?;
    crate::encode_bounded_messagepack(value, limit.min(MAX_TELEMETRY_RECORD_BYTES))
        .map_err(|error| TelemetryError::Invalid(error.to_string()))
}

/// Decodes and validates a record, bounded by `limit` and
/// [`MAX_TELEMETRY_RECORD_BYTES`].
///
/// # Errors
///
/// Returns a [`TelemetryError`] for undecodable, oversized or invalid bytes.
pub fn decode_telemetry<T: TelemetryRecord>(bytes: &[u8], limit: usize) -> Result<T> {
    let value: T = crate::decode_bounded_messagepack(bytes, limit.min(MAX_TELEMETRY_RECORD_BYTES))
        .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
    value.validate()?;
    Ok(value)
}

/// Checks that telemetry text is at most `limit` bytes and has no NUL.
///
/// # Errors
///
/// Returns [`TelemetryError::Invalid`] otherwise.
pub fn validate_telemetry_text(value: &str, limit: usize) -> Result<()> {
    if value.len() > limit || value.contains('\0') {
        return Err(TelemetryError::Invalid(
            "oversized or invalid telemetry text".into(),
        ));
    }
    Ok(())
}

/// Checks attribute count, unique and unreserved names, text bounds and finite
/// numbers.
///
/// # Errors
///
/// Returns a [`TelemetryError`] describing the first violation.
pub fn validate_telemetry_attributes(values: &TelemetryAttributes) -> Result<()> {
    if values.len() > MAX_TELEMETRY_ATTRIBUTES {
        return Err(TelemetryError::Capacity("telemetry attributes"));
    }
    let mut names = BTreeSet::new();
    for (name, value) in values {
        validate_telemetry_text(name, 256)?;
        if name.is_empty()
            || !names.insert(name)
            || [
                "instance_id",
                "graph_id",
                "component_id",
                "component_role",
                "component_kind",
                "plugin_kind",
                "generation",
                "role",
                "trace_id",
                "span_id",
            ]
            .contains(&name.as_str())
        {
            return Err(TelemetryError::Invalid(
                "duplicate or reserved telemetry attribute".into(),
            ));
        }
        match value {
            TelemetryAttribute::String(value) => {
                validate_telemetry_text(value, MAX_TELEMETRY_TEXT_BYTES)?
            }
            TelemetryAttribute::F64(value) if !value.is_finite() => {
                return Err(TelemetryError::Invalid("non-finite telemetry value".into()))
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_links(values: &[TelemetrySpanLink]) -> Result<()> {
    if values.len() > MAX_TELEMETRY_LINKS {
        return Err(TelemetryError::Capacity("span links"));
    }
    for value in values {
        validate_telemetry_attributes(&value.attributes)?;
    }
    Ok(())
}

impl TelemetryRecord for CompletedSpan {
    fn validate(&self) -> Result<()> {
        validate_telemetry_text(&self.name, 256)?;
        validate_telemetry_text(&self.target, 256)?;
        if self.name.is_empty()
            || self.end_time_unix_ns < self.start_time_unix_ns
            || self.parent_span_id == Some([0; 8])
        {
            return Err(TelemetryError::Invalid(
                "invalid span name, parent or timestamps".into(),
            ));
        }
        validate_telemetry_attributes(&self.attributes)?;
        validate_links(&self.links)?;
        if self.events.len() > MAX_TELEMETRY_EVENTS {
            return Err(TelemetryError::Capacity("span events"));
        }
        for event in &self.events {
            validate_telemetry_text(&event.name, 256)?;
            if event.time_unix_ns < self.start_time_unix_ns
                || event.time_unix_ns > self.end_time_unix_ns
            {
                return Err(TelemetryError::Invalid(
                    "span event time is outside the span".into(),
                ));
            }
            validate_telemetry_attributes(&event.attributes)?;
        }
        Ok(())
    }
}

impl TelemetryRecord for TelemetryLogRecord {
    fn validate(&self) -> Result<()> {
        validate_telemetry_text(&self.target, 256)?;
        validate_telemetry_text(&self.message, MAX_TELEMETRY_TEXT_BYTES)?;
        validate_telemetry_attributes(&self.attributes)
    }
}

impl TelemetryRecord for RootSpanRequest {
    fn validate(&self) -> Result<()> {
        if self.trace_id == [0; 16] || self.name.is_empty() {
            return Err(TelemetryError::Invalid("invalid root span identity".into()));
        }
        validate_telemetry_text(&self.name, 256)?;
        validate_telemetry_text(&self.target, 256)?;
        validate_telemetry_attributes(&self.attributes)?;
        validate_links(&self.links)
    }
}

impl TelemetryRecord for RootSpanDecision {
    fn validate(&self) -> Result<()> {
        TraceContext::new(
            [1; 16],
            [1; 8],
            u8::from(self.sampled),
            self.trace_state.as_deref().map(Into::into),
        )?;
        Ok(())
    }
}

impl TelemetryRecord for PluginTelemetryConfig {
    fn validate(&self) -> Result<()> {
        self.limits.validate()?;
        if self.scope.component_id().is_none() {
            return Err(TelemetryError::Invalid(
                "plugin telemetry requires component scope".into(),
            ));
        }
        MetricRegistration::plugin_name(&self.plugin_kind, "validation")?;
        validate_telemetry_text(&self.plugin_kind, MAX_PLUGIN_KIND_BYTES)?;
        validate_telemetry_text(&self.trace_directives, MAX_TELEMETRY_TEXT_BYTES)?;
        validate_telemetry_text(&self.log_directives, MAX_TELEMETRY_TEXT_BYTES)?;
        if self.metric_exclusions.len() > 64 {
            return Err(TelemetryError::Capacity("metric exclusions"));
        }
        for value in &self.metric_exclusions {
            validate_telemetry_text(value, 256)?;
        }
        if let PluginRootSampling::Ratio(value) = self.sampling {
            super::SamplingRatio::new(value)?;
        }
        Ok(())
    }
}

impl TelemetryRecord for PluginMetricRegistration {
    fn validate(&self) -> Result<()> {
        MetricRegistration::plugin_name("validation", &self.leaf)?;
        validate_telemetry_text(&self.leaf, 256)?;
        validate_telemetry_text(&self.description, 1024)?;
        if self.labels.len() > 16 {
            return Err(TelemetryError::Capacity("metric labels"));
        }
        for (key, value) in &self.labels {
            validate_telemetry_text(key, 64)?;
            validate_telemetry_text(value, 1024)?;
        }
        Ok(())
    }
}

impl TelemetryRecord for PluginMetricUpdate {
    fn validate(&self) -> Result<()> {
        if self.handle().0 == 0 {
            return Err(TelemetryError::Invalid("zero metric handle".into()));
        }
        match self {
            Self::GaugeSet { value, .. }
            | Self::GaugeIncrement { value, .. }
            | Self::GaugeDecrement { value, .. }
            | Self::HistogramRecord { value, .. }
                if !value.is_finite() =>
            {
                Err(TelemetryError::Invalid("non-finite metric update".into()))
            }
            _ => Ok(()),
        }
    }
}

fn text<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<String, D::Error> {
    struct Text;
    impl Visitor<'_> for Text {
        type Value = String;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("bounded telemetry text")
        }
        fn visit_str<E: Error>(self, value: &str) -> std::result::Result<String, E> {
            validate_telemetry_text(value, MAX_TELEMETRY_TEXT_BYTES).map_err(E::custom)?;
            Ok(value.to_owned())
        }
    }
    deserializer.deserialize_str(Text)
}

fn sequence<'de, T: Deserialize<'de>, D: Deserializer<'de>, const N: usize>(
    deserializer: D,
) -> std::result::Result<Vec<T>, D::Error> {
    struct Sequence<T, const N: usize>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Sequence<T, N> {
        type Value = Vec<T>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "at most {N} telemetry entries")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut sequence: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            if sequence.size_hint().is_some_and(|count| count > N) {
                return Err(A::Error::custom("telemetry collection limit"));
            }
            let mut values = Vec::with_capacity(sequence.size_hint().unwrap_or(0).min(N));
            while let Some(value) = sequence.next_element()? {
                if values.len() == N {
                    return Err(A::Error::custom("telemetry collection limit"));
                }
                values.push(value);
            }
            Ok(values)
        }
    }
    deserializer.deserialize_seq(Sequence::<T, N>(PhantomData))
}

fn attributes<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<TelemetryAttributes, D::Error> {
    sequence::<_, _, MAX_TELEMETRY_ATTRIBUTES>(deserializer)
}
fn links<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<TelemetrySpanLink>, D::Error> {
    sequence::<_, _, MAX_TELEMETRY_LINKS>(deserializer)
}
fn events<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<TelemetrySpanEvent>, D::Error> {
    sequence::<_, _, MAX_TELEMETRY_EVENTS>(deserializer)
}
fn labels<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<(String, String)>, D::Error> {
    sequence::<_, _, 16>(deserializer)
}
fn exclusions<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    sequence::<_, _, 64>(deserializer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> CompletedSpan {
        CompletedSpan {
            name: "plugin.decode".into(),
            target: "test".into(),
            context: TraceContext::new([1; 16], [2; 8], 1, Some("vendor=value".into())).unwrap(),
            parent_span_id: Some([3; 8]),
            links: vec![],
            start_time_unix_ns: 10,
            end_time_unix_ns: 20,
            status: TelemetrySpanStatus::Ok,
            attributes: vec![("count".into(), TelemetryAttribute::I64(5))],
            events: vec![TelemetrySpanEvent {
                name: "decoded".into(),
                time_unix_ns: 15,
                attributes: vec![],
            }],
        }
    }

    #[test]
    fn completed_records_preserve_identity_timing_fields_and_limits() {
        let span = span();
        let bytes = encode_telemetry(&span, MAX_TELEMETRY_RECORD_BYTES).unwrap();
        assert_eq!(
            decode_telemetry::<CompletedSpan>(&bytes, bytes.len()).unwrap(),
            span
        );
        assert!(decode_telemetry::<CompletedSpan>(&bytes, bytes.len() - 1).is_err());
        assert!(encode_telemetry(&span, bytes.len() - 1).is_err());
        assert!(decode_telemetry::<CompletedSpan>(
            &bytes[..bytes.len() - 1],
            MAX_TELEMETRY_RECORD_BYTES
        )
        .is_err());
        assert!(decode_telemetry::<CompletedSpan>(
            &[0xdd, 0xff, 0xff, 0xff, 0xff],
            MAX_TELEMETRY_RECORD_BYTES
        )
        .is_err());
    }

    #[test]
    fn decoding_cannot_allocate_unbounded_collections_or_bypass_record_validation() {
        for fault in 0..6 {
            let mut value = span();
            match fault {
                0 => {
                    value.attributes = vec![
                        ("x".into(), TelemetryAttribute::Bool(true));
                        MAX_TELEMETRY_ATTRIBUTES + 1
                    ]
                }
                1 => value.name = "x".repeat(MAX_TELEMETRY_TEXT_BYTES + 1),
                2 => value.parent_span_id = Some([0; 8]),
                3 => value.events[0].time_unix_ns = 21,
                4 => {
                    value.attributes = vec![(
                        "instance_id".into(),
                        TelemetryAttribute::String("spoof".into()),
                    )]
                }
                _ => {
                    value.attributes =
                        vec![("value".into(), TelemetryAttribute::F64(f64::INFINITY))]
                }
            }
            let bytes = rmp_serde::to_vec_named(&value).unwrap();
            assert!(
                decode_telemetry::<CompletedSpan>(&bytes, MAX_TELEMETRY_RECORD_BYTES).is_err(),
                "fault {fault}"
            );
        }
    }

    #[test]
    fn collection_limits_and_submission_codes_are_not_silent_defaults() {
        let limits = TelemetryLimits::default();
        assert!(limits.validate().is_ok());
        for value in [
            TelemetryLimits {
                records: 0,
                ..limits
            },
            TelemetryLimits {
                bytes: limits.record_bytes - 1,
                ..limits
            },
            TelemetryLimits {
                record_bytes: MAX_TELEMETRY_RECORD_BYTES + 1,
                ..limits
            },
            TelemetryLimits {
                open_spans: MAX_PLUGIN_OPEN_SPANS + 1,
                ..limits
            },
            TelemetryLimits {
                bindings: MAX_PLUGIN_BINDINGS + 1,
                ..limits
            },
        ] {
            assert!(value.validate().is_err());
        }
        for code in 0..4 {
            assert_eq!(TelemetrySubmission::try_from(code).unwrap() as u32, code);
        }
        assert!(TelemetrySubmission::try_from(4).is_err());
    }
}
