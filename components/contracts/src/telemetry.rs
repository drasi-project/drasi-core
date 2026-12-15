// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Backend-neutral observation definitions, collection policy and registration.
//! No subscriber, recorder, exporter, graph owner or transport is installed.

mod catalogue;
mod execution;
mod execution_scope;
pub mod facade;
mod handled_branch;
mod lifetime;
#[cfg(feature = "otel-context")]
mod otel;
#[cfg(feature = "otel-context")]
mod otel_completed;
mod plugin;
mod query;
mod records;
mod registration;
mod scoped_metrics;

pub use catalogue::*;
pub use execution::*;
pub use execution_scope::*;
pub use handled_branch::*;
pub use lifetime::*;
#[cfg(feature = "otel-context")]
pub use otel::*;
#[cfg(feature = "otel-context")]
pub use otel_completed::*;
pub use plugin::*;
pub use query::*;
pub use records::*;
pub use registration::*;
pub use scoped_metrics::*;

use crate::{ComponentId, ComponentRole};
use std::{str::FromStr, sync::Arc};

/// A telemetry configuration, registration or record error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TelemetryError {
    /// A setting or record is invalid.
    #[error("invalid telemetry configuration: {0}")]
    Invalid(String),
    /// The telemetry capability is not implemented.
    #[error("telemetry capability is not implemented: {0}")]
    Unsupported(&'static str),
    /// A metric is registered again with a different definition.
    #[error("conflicting metric definition for '{0}'")]
    Conflict(String),
    /// A registration or record bound is exhausted.
    #[error("telemetry registration capacity exhausted: {0}")]
    Capacity(&'static str),
    /// A telemetry lock was poisoned.
    #[error(transparent)]
    Poisoned(#[from] crate::sync::Poisoned),
    /// The telemetry binding has been retired.
    #[error("telemetry binding has been retired")]
    Retired,
}

/// The result of a telemetry operation.
pub type Result<T> = std::result::Result<T, TelemetryError>;

/// Bounds on the trace links one batch span carries.
#[derive(Debug, Clone, Copy)]
pub struct TraceLinkLimits {
    /// The most links.
    pub max_links: usize,
    /// The most encoded bytes of the linked contexts.
    pub max_bytes: usize,
}

impl Default for TraceLinkLimits {
    fn default() -> Self {
        Self {
            max_links: 128,
            max_bytes: 64 * 1024,
        }
    }
}

impl TraceLinkLimits {
    /// Returns the limits if both are positive.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] otherwise.
    pub fn validate(self) -> Result<Self> {
        if self.max_links == 0 || self.max_bytes == 0 {
            return Err(TelemetryError::Invalid(
                "trace link count and byte limits must be positive".into(),
            ));
        }
        Ok(self)
    }
}

/// The trace parent of work done for a batch of inputs.
#[derive(Debug)]
pub struct BatchTraceParent {
    /// The parent context: the inputs' shared trace, or empty when they differ.
    pub parent: ExecutionContext,
    /// Links to the inputs' distinct traces when they differ.
    pub links: Vec<TraceContext>,
    /// Whether links were dropped to stay within the limits.
    pub links_truncated: bool,
}

impl BatchTraceParent {
    // INVARIANT: identical contextual inputs
    /// Chooses the trace parent of a batch from its inputs' contexts.
    ///
    /// Inputs that all share one trace make it the parent; otherwise the batch
    /// starts a new root linked to each distinct input trace, within `limits`.
    #[allow(clippy::expect_used)]
    pub fn select<'a>(
        contexts: impl IntoIterator<Item = &'a ExecutionContext>,
        limits: TraceLinkLimits,
    ) -> Self {
        let mut contexts = contexts.into_iter().peekable();
        let first = contexts.peek().and_then(|context| context.trace()).cloned();
        let mut identical = first.is_some();
        let mut links = Vec::new();
        let mut bytes = 0usize;
        let mut links_truncated = false;
        for context in contexts {
            identical &= context.trace() == first.as_ref();
            let Some(trace) = context.trace() else {
                continue;
            };
            if links.iter().any(|link: &TraceContext| {
                link.trace_id() == trace.trace_id() && link.span_id() == trace.span_id()
            }) {
                continue;
            }
            let size = context.clone().without_handled_branch().transport_size();
            if links.len() < limits.max_links && size <= limits.max_bytes.saturating_sub(bytes) {
                bytes += size;
                links.push(trace.clone());
            } else {
                links_truncated = true;
            }
        }
        if identical {
            Self {
                parent: ExecutionContext::new(first.expect("identical contextual inputs")),
                links: Vec::new(),
                links_truncated: false,
            }
        } else {
            Self {
                parent: ExecutionContext::default(),
                links,
                links_truncated,
            }
        }
    }
}

/// How much telemetry DrasiLib collects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TelemetryProfile {
    /// No telemetry.
    #[default]
    Off,
    /// The basic spans and metrics.
    Basic,
    /// The basic telemetry plus debug detail.
    Debug,
    /// The basic telemetry plus persistence detail.
    Persistence,
}

impl FromStr for TelemetryProfile {
    type Err = TelemetryError;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "off" => Ok(Self::Off),
            "basic" => Ok(Self::Basic),
            "debug" => Ok(Self::Debug),
            "persistence" => Ok(Self::Persistence),
            _ => Err(TelemetryError::Invalid(format!(
                "unknown profile '{value}'"
            ))),
        }
    }
}

impl TelemetryProfile {
    /// Returns the profile's policy with default settings.
    pub fn resolve(self) -> ResolvedTelemetry {
        ResolvedTelemetry {
            profile: self,
            traces: self != Self::Off,
            metrics: self != Self::Off,
            exclusions: Arc::from([]),
            sampling: RootSampling::Always,
            distributed_tracing: false,
            plugin_metrics: false,
            plugin_query_observations: false,
            handled_branch: None,
        }
    }
}

/// How new root spans are sampled.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum RootSampling {
    /// Samples every root span.
    #[default]
    Always,
    /// Samples no root span.
    Never,
    /// Samples a fraction of root spans.
    Ratio(SamplingRatio),
}

/// `always`, `never` or a fraction from 0 to 1.
impl serde::Serialize for RootSampling {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Always => serializer.serialize_str("always"),
            Self::Never => serializer.serialize_str("never"),
            Self::Ratio(ratio) => serializer.serialize_f64(ratio.value()),
        }
    }
}

impl<'de> serde::Deserialize<'de> for RootSampling {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = RootSampling;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("`always`, `never` or a fraction from 0 to 1")
            }
            fn visit_str<E: serde::de::Error>(
                self,
                value: &str,
            ) -> std::result::Result<Self::Value, E> {
                match value {
                    "always" => Ok(RootSampling::Always),
                    "never" => Ok(RootSampling::Never),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Str(value), &self)),
                }
            }
            fn visit_f64<E: serde::de::Error>(
                self,
                value: f64,
            ) -> std::result::Result<Self::Value, E> {
                SamplingRatio::new(value)
                    .map(RootSampling::Ratio)
                    .map_err(E::custom)
            }
            fn visit_u64<E: serde::de::Error>(
                self,
                value: u64,
            ) -> std::result::Result<Self::Value, E> {
                self.visit_f64(value as f64)
            }
            fn visit_i64<E: serde::de::Error>(
                self,
                value: i64,
            ) -> std::result::Result<Self::Value, E> {
                self.visit_f64(value as f64)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// A sampling fraction between zero and one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SamplingRatio(f64);

impl SamplingRatio {
    /// Returns a ratio.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] unless `value` is finite and between
    /// zero and one.
    pub fn new(value: f64) -> Result<Self> {
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(TelemetryError::Invalid(
                "sampling ratio must be finite and between zero and one".into(),
            ));
        }
        Ok(Self(value))
    }

    /// Returns the fraction.
    pub fn value(self) -> f64 {
        self.0
    }
}

impl RootSampling {
    /// Returns whether a span is sampled: a child inherits its parent's
    /// decision, and only a new root under a ratio asks `choose_root`.
    pub fn decide(self, parent: Option<bool>, choose_root: impl FnOnce(Self) -> bool) -> bool {
        parent.unwrap_or_else(|| match self {
            Self::Always => true,
            Self::Never => false,
            Self::Ratio(_) => choose_root(self),
        })
    }
}

/// Telemetry settings: a profile and its refinements, resolved into a
/// [`ResolvedTelemetry`] policy.
///
/// Serialized in the form of a graph definition's `instance.telemetry`; an
/// absent key keeps its default.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct TelemetrySettings {
    profile: TelemetryProfile,
    #[serde(rename = "tracing")]
    traces: bool,
    metrics: bool,
    #[serde(rename = "excludeMetrics")]
    exclusions: Vec<String>,
    sampling: RootSampling,
    #[serde(rename = "requireDistributedTracing")]
    distributed_tracing: bool,
    #[serde(rename = "requirePluginMetrics")]
    plugin_metrics: bool,
    #[serde(rename = "requirePluginQueryObservations")]
    plugin_query_observations: bool,
    #[serde(
        rename = "handledBranchLatency",
        skip_serializing_if = "Option::is_none"
    )]
    handled_branch: Option<HandledBranchLimits>,
}

impl Default for TelemetrySettings {
    fn default() -> Self {
        Self::new(TelemetryProfile::Off)
    }
}

impl TelemetrySettings {
    /// Returns settings for `profile` with tracing and metrics on and every root
    /// sampled.
    pub fn new(profile: TelemetryProfile) -> Self {
        Self {
            profile,
            traces: true,
            metrics: true,
            exclusions: Vec::new(),
            sampling: RootSampling::Always,
            distributed_tracing: false,
            plugin_metrics: false,
            plugin_query_observations: false,
            handled_branch: None,
        }
    }

    /// Turns tracing on or off within the profile.
    pub fn with_tracing(mut self, enabled: bool) -> Self {
        self.traces = enabled;
        self
    }

    /// Turns metrics on or off within the profile.
    pub fn with_metrics(mut self, enabled: bool) -> Self {
        self.metrics = enabled;
        self
    }

    /// Excludes metrics whose names contain `substring`.
    ///
    /// Substrings are literal; `*` is not a wildcard. An empty substring
    /// excludes all.
    pub fn exclude_metrics(mut self, substring: impl Into<String>) -> Self {
        self.exclusions.push(substring.into());
        self
    }

    /// Sets how new root spans are sampled.
    pub fn with_sampling(mut self, sampling: RootSampling) -> Self {
        self.sampling = sampling;
        self
    }

    /// Requires distributed tracing support.
    pub fn require_distributed_tracing(mut self) -> Self {
        self.distributed_tracing = true;
        self
    }

    /// Requires plugins to support plugin metrics.
    pub fn require_plugin_metrics(mut self) -> Self {
        self.plugin_metrics = true;
        self
    }

    /// Requires plugins to support query observations before construction.
    pub fn require_plugin_query_observations(mut self) -> Self {
        self.plugin_query_observations = true;
        self
    }

    /// Turns on source-to-handled-reaction timing, independent of traces and
    /// sampling.
    ///
    /// Metric disablement and exclusions still take precedence.
    pub fn with_handled_branch_latency(mut self, limits: HandledBranchLimits) -> Self {
        self.handled_branch = Some(limits);
        self
    }

    /// Resolves the settings into a policy.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for more than 64 metric exclusions or
    /// one longer than 256 bytes, invalid handled-branch limits, required plugin
    /// metrics without metrics, or required query observations without tracing or
    /// metrics.
    pub fn resolve(&self) -> Result<ResolvedTelemetry> {
        if self.exclusions.len() > 64 || self.exclusions.iter().any(|value| value.len() > 256) {
            return Err(TelemetryError::Invalid(
                "at most 64 metric exclusions of 256 bytes each are supported".into(),
            ));
        }
        let mut policy = self.profile.resolve();
        policy.traces &= self.traces;
        policy.metrics &= self.metrics;
        policy.exclusions = self.exclusions.clone().into();
        policy.sampling = self.sampling;
        policy.distributed_tracing = self.distributed_tracing;
        policy.plugin_metrics = self.plugin_metrics;
        policy.plugin_query_observations = self.plugin_query_observations;
        policy.handled_branch = self
            .handled_branch
            .map(HandledBranchLimits::validate)
            .transpose()?;
        if self.plugin_metrics && !policy.metrics {
            return Err(TelemetryError::Invalid(
                "required metrics need enabled metric collection".into(),
            ));
        }
        if self.plugin_query_observations && !policy.traces && !policy.metrics {
            return Err(TelemetryError::Invalid(
                "required query observations need enabled tracing or metric collection".into(),
            ));
        }
        Ok(policy)
    }
}

/// A resolved telemetry policy: which spans and metrics are collected.
#[derive(Debug, Clone)]
pub struct ResolvedTelemetry {
    profile: TelemetryProfile,
    traces: bool,
    metrics: bool,
    exclusions: Arc<[String]>,
    sampling: RootSampling,
    distributed_tracing: bool,
    plugin_metrics: bool,
    plugin_query_observations: bool,
    handled_branch: Option<HandledBranchLimits>,
}

impl Default for ResolvedTelemetry {
    fn default() -> Self {
        TelemetryProfile::Off.resolve()
    }
}

impl ResolvedTelemetry {
    /// Returns the handled-branch latency limits, when that metric is collected.
    pub fn handled_branch_limits(&self) -> Option<HandledBranchLimits> {
        self.handled_branch.filter(|_| {
            self.allows_metric(crate::telemetry::metric_names::PIPELINE_END_TO_END_DURATION)
        })
    }

    /// Returns whether plugins must support plugin metrics.
    pub fn plugin_metrics_required(&self) -> bool {
        self.plugin_metrics
    }
    /// Returns whether plugins must support query observations.
    pub fn plugin_query_observations_required(&self) -> bool {
        self.plugin_query_observations
    }
    /// Returns the excluded metric-name substrings.
    pub fn metric_exclusions(&self) -> &[String] {
        &self.exclusions
    }
    /// Returns whether distributed tracing is required.
    pub fn distributed_tracing_required(&self) -> bool {
        self.distributed_tracing
    }

    /// Returns the profile.
    pub fn profile(&self) -> TelemetryProfile {
        self.profile
    }

    /// Returns whether spans are collected.
    pub fn tracing_enabled(&self) -> bool {
        self.traces
    }

    /// Returns whether metrics are collected.
    pub fn metrics_enabled(&self) -> bool {
        self.metrics
    }

    /// Returns whether spans or metrics are collected.
    pub fn enabled(&self) -> bool {
        self.traces || self.metrics
    }

    /// Returns how new root spans are sampled.
    pub fn sampling(&self) -> RootSampling {
        self.sampling
    }

    /// Returns whether the profile collects observations of this detail.
    pub fn allows_detail(&self, detail: ObservationDetail) -> bool {
        match detail {
            ObservationDetail::Basic => self.profile != TelemetryProfile::Off,
            ObservationDetail::Debug => self.profile == TelemetryProfile::Debug,
            ObservationDetail::Persistence => self.profile == TelemetryProfile::Persistence,
            ObservationDetail::Deferred => false,
        }
    }

    /// Returns whether the named catalogue span is collected.
    pub fn allows_span(&self, name: &str) -> bool {
        self.traces
            && SPANS
                .iter()
                .find(|span| span.name == name)
                .is_some_and(|span| self.allows_detail(span.detail))
    }

    /// Returns whether the named metric is collected: metrics are on, no
    /// exclusion matches, and a catalogue metric's detail is allowed.
    pub fn allows_metric(&self, name: &str) -> bool {
        self.metrics
            && !self.exclusions.iter().any(|part| name.contains(part))
            && METRICS
                .iter()
                .find(|metric| metric.name == name)
                .is_none_or(|metric| {
                    if metric.name == crate::telemetry::metric_names::PIPELINE_END_TO_END_DURATION {
                        self.handled_branch.is_some() && self.profile != TelemetryProfile::Off
                    } else {
                        self.allows_detail(metric.detail)
                    }
                })
    }
}

/// The `component_kind` metric label of a component without a kind: one a
/// program built without a factory.
pub const NO_KIND_LABEL: &str = "none";

/// A component as telemetry identifies it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedComponent {
    /// The component.
    pub id: ComponentId,
    /// The component's role.
    pub role: ComponentRole,
    /// The component's kind, `<publisher>.<role>/<name>`; `None` for a
    /// component a program built without a factory.
    pub kind: Option<Arc<str>>,
    /// Whether the component is a Continuous Query.
    pub continuous_query: bool,
}

impl ScopedComponent {
    /// Returns a component of `role` without a kind.
    pub fn new(id: ComponentId, role: ComponentRole) -> Self {
        Self {
            id,
            role,
            kind: None,
            continuous_query: false,
        }
    }

    /// Returns the component a descriptor and its kind describe. It is a
    /// Continuous Query only when it is a continuous model whose descriptor
    /// says so.
    pub fn described(
        role: ComponentRole,
        descriptor: &crate::ComponentDescriptor,
        kind: Option<&str>,
    ) -> Self {
        Self {
            id: descriptor.id().clone(),
            role,
            kind: kind.map(Arc::from),
            continuous_query: role == ComponentRole::ContinuousModel
                && descriptor.is_continuous_query(),
        }
    }

    /// Returns the component with its kind.
    pub fn with_kind(mut self, kind: impl Into<Arc<str>>) -> Self {
        self.kind = Some(kind.into());
        self
    }

    /// Returns the component as a Continuous Query.
    pub fn with_continuous_query(mut self) -> Self {
        self.continuous_query = true;
        self
    }
}

/// The DrasiLib instance, graph and optional component telemetry belongs to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "TelemetryScopeRecord")]
pub struct TelemetryScope {
    instance_id: Arc<str>,
    graph_id: Arc<str>,
    component: Option<ScopedComponent>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TelemetryScopeRecord {
    instance_id: Arc<str>,
    graph_id: Arc<str>,
    component: Option<ScopedComponent>,
}

impl TryFrom<TelemetryScopeRecord> for TelemetryScope {
    type Error = TelemetryError;

    fn try_from(value: TelemetryScopeRecord) -> Result<Self> {
        let scope = Self::graph(value.instance_id, value.graph_id)?;
        Ok(match value.component {
            Some(component) => scope.scoped(component),
            None => scope,
        })
    }
}

impl TelemetryScope {
    /// Returns the scope of a graph in an instance.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for an empty identifier or one with
    /// whitespace or control characters.
    pub fn graph(instance_id: impl Into<Arc<str>>, graph_id: impl Into<Arc<str>>) -> Result<Self> {
        let instance_id = instance_id.into();
        let graph_id = graph_id.into();
        for value in [&instance_id, &graph_id] {
            crate::validate_identifier("telemetry scope", value)
                .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
        }
        Ok(Self {
            instance_id,
            graph_id,
            component: None,
        })
    }

    /// Returns this scope narrowed to a component of `role`. Add its kind
    /// with [`Self::with_kind`] and mark a Continuous Query with
    /// [`Self::with_continuous_query`].
    pub fn component(&self, id: ComponentId, role: ComponentRole) -> Self {
        self.scoped(ScopedComponent::new(id, role))
    }

    /// Returns this scope narrowed to `component`.
    pub fn scoped(&self, component: ScopedComponent) -> Self {
        Self {
            instance_id: self.instance_id.clone(),
            graph_id: self.graph_id.clone(),
            component: Some(component),
        }
    }

    /// Returns a component scope with the component's kind; a graph scope is
    /// returned unchanged.
    pub fn with_kind(mut self, kind: impl Into<Arc<str>>) -> Self {
        if let Some(component) = &mut self.component {
            component.kind = Some(kind.into());
        }
        self
    }

    /// Returns a component scope with the component marked a Continuous
    /// Query; a graph scope is returned unchanged.
    pub fn with_continuous_query(mut self) -> Self {
        if let Some(component) = &mut self.component {
            component.continuous_query = true;
        }
        self
    }

    /// Returns the DrasiLib instance identifier.
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Returns the graph identifier.
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }

    /// Returns the component, for a component scope.
    pub fn component_id(&self) -> Option<&ComponentId> {
        self.component.as_ref().map(|component| &component.id)
    }

    /// Returns the component's role, for a component scope.
    pub fn role(&self) -> Option<ComponentRole> {
        self.component.as_ref().map(|component| component.role)
    }

    /// Returns the component's kind, for a component scope whose component
    /// has one.
    pub fn kind(&self) -> Option<&str> {
        self.component
            .as_ref()
            .and_then(|component| component.kind.as_deref())
    }

    /// Whether this is the scope of a Continuous Query.
    pub fn is_continuous_query(&self) -> bool {
        self.component
            .as_ref()
            .is_some_and(|component| component.continuous_query)
    }

    /// Returns the component of a component scope.
    pub fn scoped_component(&self) -> Option<&ScopedComponent> {
        self.component.as_ref()
    }

    /// Returns the scope as metric labels: `instance_id`, `graph_id` and, for
    /// a component, `component_id`, `component_role` and `component_kind`
    /// ([`NO_KIND_LABEL`] for a component without a kind, because a label
    /// value cannot be empty).
    pub fn labels(&self) -> Vec<(String, String)> {
        let mut labels = vec![
            ("instance_id".into(), self.instance_id.to_string()),
            ("graph_id".into(), self.graph_id.to_string()),
        ];
        if let Some(component) = &self.component {
            labels.push(("component_id".into(), component.id.to_string()));
            labels.push(("component_role".into(), component.role.as_str().into()));
            labels.push((
                "component_kind".into(),
                component.kind.as_deref().unwrap_or(NO_KIND_LABEL).into(),
            ));
        }
        labels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn profile_and_signal_matrix() {
        for profile in [
            TelemetryProfile::Off,
            TelemetryProfile::Basic,
            TelemetryProfile::Debug,
            TelemetryProfile::Persistence,
        ] {
            for traces in [false, true] {
                for metrics in [false, true] {
                    let policy = TelemetrySettings::new(profile)
                        .with_tracing(traces)
                        .with_metrics(metrics)
                        .resolve()
                        .unwrap();
                    assert_eq!(
                        policy.tracing_enabled(),
                        traces && profile != TelemetryProfile::Off
                    );
                    assert_eq!(
                        policy.metrics_enabled(),
                        metrics && profile != TelemetryProfile::Off
                    );
                    assert_eq!(
                        policy.allows_span("query.evaluate"),
                        traces && profile == TelemetryProfile::Debug
                    );
                    assert!(!policy.allows_metric(
                        crate::telemetry::metric_names::PIPELINE_END_TO_END_DURATION
                    ));
                }
            }
        }
        assert!("invalid".parse::<TelemetryProfile>().is_err());
    }

    #[test]
    fn settings_use_the_instance_telemetry_form() {
        let settings: TelemetrySettings = serde_json::from_value(serde_json::json!({
            "profile": "basic",
            "metrics": false,
            "sampling": 0.25,
            "handledBranchLatency": {}
        }))
        .unwrap();
        assert_eq!(
            settings,
            TelemetrySettings::new(TelemetryProfile::Basic)
                .with_metrics(false)
                .with_sampling(RootSampling::Ratio(SamplingRatio::new(0.25).unwrap()))
                .with_handled_branch_latency(HandledBranchLimits::default())
        );
        assert_eq!(
            serde_json::from_value::<TelemetrySettings>(serde_json::to_value(&settings).unwrap())
                .unwrap(),
            settings
        );
        assert_eq!(
            serde_json::to_value(TelemetrySettings::default()).unwrap()["sampling"],
            "always"
        );
        assert!(
            serde_json::from_value::<TelemetrySettings>(serde_json::json!({
                "sampling": 2
            }))
            .is_err()
        );
    }

    #[test]
    fn exclusions_are_literal_and_cannot_enable_collection() {
        let policy = TelemetrySettings::new(TelemetryProfile::Basic)
            .exclude_metrics("query.")
            .exclude_metrics("queue.*")
            .resolve()
            .unwrap();
        assert!(!policy.allows_metric(crate::telemetry::metric_names::QUERY_EVENTS_PROCESSED));
        assert!(policy.allows_metric(crate::telemetry::metric_names::QUEUE_DEPTH));
        assert!(!TelemetrySettings::default()
            .resolve()
            .unwrap()
            .allows_metric(crate::telemetry::metric_names::ERRORS));
        assert!(!TelemetrySettings::new(TelemetryProfile::Debug)
            .exclude_metrics("")
            .resolve()
            .unwrap()
            .allows_metric(crate::telemetry::metric_names::ERRORS));
    }

    #[test]
    fn sampling_inherits_without_consulting_root_policy() {
        let sampling = RootSampling::Ratio(SamplingRatio::new(0.5).unwrap());
        for parent in [false, true] {
            assert_eq!(
                sampling.decide(Some(parent), |_| panic!("child sampled twice")),
                parent
            );
        }

        let calls = Cell::new(0);
        let decision = sampling.decide(None, |_| {
            calls.set(calls.get() + 1);
            true
        });
        assert!(decision);
        assert_eq!(calls.get(), 1);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.1, 1.1] {
            assert!(SamplingRatio::new(invalid).is_err());
        }
        for valid in [0.0, 1.0] {
            assert_eq!(SamplingRatio::new(valid).unwrap().value(), valid);
        }
        let metric = crate::telemetry::metric_names::COMPONENT_CALLS;
        for sampling in [RootSampling::Always, RootSampling::Never, sampling] {
            for traces in [false, true] {
                assert!(TelemetrySettings::new(TelemetryProfile::Basic)
                    .with_tracing(traces)
                    .with_sampling(sampling)
                    .resolve()
                    .unwrap()
                    .allows_metric(metric));
            }
        }
    }

    #[test]
    fn batch_parent_links_are_bounded_ordered_and_deduplicated() {
        let context = |trace, span, flags| {
            ExecutionContext::new(TraceContext::new([trace; 16], [span; 8], flags, None).unwrap())
        };
        let one = context(1, 1, 1);
        let two = context(1, 2, 0);
        let three = context(3, 3, 1);
        let empty = ExecutionContext::default();
        let selected = BatchTraceParent::select([&one, &one], TraceLinkLimits::default());
        assert_eq!(selected.parent, one);
        assert!(selected.links.is_empty());
        assert!(!selected.links_truncated);
        let selected = BatchTraceParent::select([&empty, &empty], TraceLinkLimits::default());
        assert!(selected.parent.is_empty());
        assert!(selected.links.is_empty());
        let selected = BatchTraceParent::select(
            [&one, &empty, &two, &one, &three],
            TraceLinkLimits {
                max_links: 2,
                max_bytes: usize::MAX,
            },
        );
        assert!(selected.parent.is_empty());
        assert_eq!(
            selected.links,
            vec![one.trace().unwrap().clone(), two.trace().unwrap().clone()]
        );
        assert!(selected.links_truncated);
        let selected = BatchTraceParent::select(
            [&one, &two],
            TraceLinkLimits {
                max_links: 10,
                max_bytes: one.transport_size(),
            },
        );
        assert_eq!(selected.links, vec![one.trace().unwrap().clone()]);
        assert!(selected.links_truncated);
        let changed_flags = context(1, 1, 0);
        let selected = BatchTraceParent::select([&one, &changed_flags], TraceLinkLimits::default());
        assert!(selected.parent.is_empty());
        assert_eq!(selected.links, vec![one.trace().unwrap().clone()]);
        assert!(!selected.links_truncated);
        assert!(TraceLinkLimits {
            max_links: 0,
            max_bytes: 1
        }
        .validate()
        .is_err());
    }

    #[test]
    fn required_context_and_metrics_are_explicit() {
        assert!(!TelemetrySettings::default()
            .resolve()
            .unwrap()
            .plugin_query_observations_required());
        assert!(matches!(
            TelemetrySettings::default()
                .require_plugin_query_observations()
                .resolve(),
            Err(TelemetryError::Invalid(_))
        ));
        assert!(matches!(
            TelemetrySettings::new(TelemetryProfile::Basic)
                .with_tracing(false)
                .with_metrics(false)
                .require_plugin_query_observations()
                .resolve(),
            Err(TelemetryError::Invalid(_))
        ));
        assert!(TelemetrySettings::new(TelemetryProfile::Basic)
            .with_metrics(false)
            .require_plugin_query_observations()
            .resolve()
            .unwrap()
            .plugin_query_observations_required());
        assert!(TelemetrySettings::default()
            .require_distributed_tracing()
            .resolve()
            .unwrap()
            .distributed_tracing_required());
        assert!(matches!(
            TelemetrySettings::default()
                .require_plugin_metrics()
                .resolve(),
            Err(TelemetryError::Invalid(_))
        ));
        assert!(TelemetrySettings::new(TelemetryProfile::Basic)
            .require_plugin_metrics()
            .resolve()
            .unwrap()
            .plugin_metrics_required());
    }
}
