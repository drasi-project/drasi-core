// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    facade::RegisteredMetric, CompletedSpan, PluginMetricHandle, PluginMetricRegistration,
    PluginMetricUpdate, PluginTelemetryConfig, Result, RootSpanDecision, RootSpanRequest,
    ScopedMetricBackend, ScopedMetricEmitter, TelemetryDiagnostics, TelemetryLogRecord,
    TelemetrySubmission,
};
use std::sync::Arc;

/// The implementation behind a [`PluginTelemetry`] binding.
///
/// Local Rust integration only. A dynamically loaded plugin translates these
/// calls to the negotiated C callbacks; no trait object or Rust owner crosses
/// that boundary.
pub trait PluginTelemetryBackend: std::fmt::Debug + Send + Sync {
    /// Returns the binding's telemetry configuration.
    fn config(&self) -> &PluginTelemetryConfig;
    /// Returns the binding's loss counters.
    fn diagnostics(&self) -> &TelemetryDiagnostics;
    /// Returns a binding of the same scope for another plugin kind.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an invalid kind or a retired binding.
    fn for_plugin(&self, kind: &str) -> Result<PluginTelemetry>;
    /// Registers a plugin metric and returns its recorder.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an invalid or conflicting registration or
    /// at capacity.
    fn register_metric(&self, registration: &PluginMetricRegistration) -> Result<RegisteredMetric>;
    /// Registers a plugin metric and returns its handle, or `None` when the metric
    /// is not collected.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an invalid or conflicting registration or
    /// at capacity.
    fn register_metric_handle(
        &self,
        registration: &PluginMetricRegistration,
    ) -> Result<Option<PluginMetricHandle>>;
    /// Records an update of a registered metric.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an unknown handle or a retired binding.
    fn update_metric(&self, update: PluginMetricUpdate) -> Result<()>;
    /// Returns whether submitted spans are collected.
    fn has_span_collector(&self) -> bool;
    /// Returns whether the binding supports query observations.
    fn supports_query_observations(&self) -> bool {
        false
    }
    /// Begins a query observation, or returns `None` when it is not collected.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported).
    fn begin_query_observation(
        &self,
        _request: &super::QueryObservationRequest,
    ) -> Result<Option<Box<dyn super::QueryObservation>>> {
        Err(super::TelemetryError::Unsupported("query observations"))
    }
    /// Records a query observation event.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported).
    fn query_observation_event(&self, _event: super::QueryObservationEvent) -> Result<()> {
        Err(super::TelemetryError::Unsupported("query observations"))
    }
    /// Returns whether the binding is still active; Host only.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported).
    fn is_active(&self) -> Result<bool> {
        Err(super::TelemetryError::Unsupported(
            "host-only binding lifetime inspection",
        ))
    }
    /// Retires the binding; Host only.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported).
    fn retire(&self) -> Result<()> {
        Err(super::TelemetryError::Unsupported(
            "host-only binding retirement",
        ))
    }
    /// Returns whether a log record (or, with `span`, a span) of `target` and
    /// `level` is wanted.
    fn enabled(&self, _target: &str, _level: super::TelemetryLogLevel, span: bool) -> bool {
        !span || self.config().tracing
    }
    /// Submits a span already encoded as a telemetry record.
    fn submit_encoded_span(&self, bytes: &[u8]) -> TelemetrySubmission;
    /// Submits a completed span.
    fn submit_span(&self, span: &CompletedSpan) -> TelemetrySubmission;
    /// Submits a log record.
    fn submit_log(&self, record: &TelemetryLogRecord) -> TelemetrySubmission;
    /// Returns the Host's sampling decision for a new root span.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) when no decision can be made.
    fn sample_root(&self, request: &RootSpanRequest) -> Result<RootSpanDecision>;
}

/// A plugin component's telemetry binding.
#[derive(Debug, Clone)]
pub struct PluginTelemetry(Arc<dyn PluginTelemetryBackend>);

impl PluginTelemetry {
    /// Returns a binding over a backend.
    pub fn new(backend: Arc<dyn PluginTelemetryBackend>) -> Self {
        Self(backend)
    }
    /// Returns the binding's telemetry configuration.
    pub fn config(&self) -> &PluginTelemetryConfig {
        self.0.config()
    }
    /// Returns the binding's loss counters.
    pub fn diagnostics(&self) -> &TelemetryDiagnostics {
        self.0.diagnostics()
    }
    /// Returns a binding of the same scope for another plugin kind.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an invalid kind or a retired binding.
    pub fn for_plugin(&self, kind: &str) -> Result<Self> {
        self.0.for_plugin(kind)
    }
    /// Returns a metric emitter that registers metrics through this binding.
    pub fn metrics(&self) -> ScopedMetricEmitter {
        ScopedMetricEmitter::new(Arc::new(self.clone()))
    }
    /// Registers a plugin metric and returns its handle, or `None` when the metric
    /// is not collected.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an invalid or conflicting registration or
    /// at capacity.
    pub fn register_metric_handle(
        &self,
        registration: &PluginMetricRegistration,
    ) -> Result<Option<PluginMetricHandle>> {
        self.0.register_metric_handle(registration)
    }
    /// Records an update of a registered metric.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) for an unknown handle or a retired binding.
    pub fn update_metric(&self, update: PluginMetricUpdate) -> Result<()> {
        self.0.update_metric(update)
    }
    /// Returns whether submitted spans are collected.
    pub fn has_span_collector(&self) -> bool {
        self.0.has_span_collector()
    }
    /// Returns whether the binding supports query observations.
    pub fn supports_query_observations(&self) -> bool {
        self.0.supports_query_observations()
    }
    /// Begins a query observation, or returns `None` when it is not collected.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported) when the binding does not support
    /// query observations.
    pub fn begin_query_observation(
        &self,
        request: &super::QueryObservationRequest,
    ) -> Result<Option<Box<dyn super::QueryObservation>>> {
        self.0.begin_query_observation(request)
    }
    /// Records a query observation event.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported) when the binding does not support
    /// query observations.
    pub fn query_observation_event(&self, event: super::QueryObservationEvent) -> Result<()> {
        self.0.query_observation_event(event)
    }
    #[doc(hidden)]
    pub fn is_active(&self) -> Result<bool> {
        self.0.is_active()
    }
    #[doc(hidden)]
    pub fn retire(&self) -> Result<()> {
        self.0.retire()
    }
    /// Returns whether a log record (or, with `span`, a span) of `target` and
    /// `level` is wanted.
    pub fn enabled(&self, target: &str, level: super::TelemetryLogLevel, span: bool) -> bool {
        self.0.enabled(target, level, span)
    }
    #[doc(hidden)]
    pub fn binding_key(&self) -> usize {
        self.0.config() as *const PluginTelemetryConfig as usize
    }
    /// Submits a span already encoded as a telemetry record.
    pub fn submit_encoded_span(&self, bytes: &[u8]) -> TelemetrySubmission {
        self.0.submit_encoded_span(bytes)
    }
    /// Submits a completed span.
    pub fn submit_span(&self, span: &CompletedSpan) -> TelemetrySubmission {
        self.0.submit_span(span)
    }

    /// Submits a log record.
    pub fn submit_log(&self, record: &TelemetryLogRecord) -> TelemetrySubmission {
        self.0.submit_log(record)
    }
    /// Returns the Host's sampling decision for a new root span.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) when no decision can be made.
    pub fn sample_root(&self, request: &RootSpanRequest) -> Result<RootSpanDecision> {
        self.0.sample_root(request)
    }
}

/// A span collected from a plugin, with its attribution.
#[derive(Debug, Clone)]
pub struct CollectedSpan {
    /// The component the span belongs to.
    pub scope: super::TelemetryScope,
    /// The component's generation.
    pub generation: u64,
    /// The plugin's kind.
    pub plugin_kind: String,
    /// The span.
    pub span: CompletedSpan,
}

/// The Host's processor of spans collected from plugins.
///
/// `process` runs on the collection worker, never in an
/// FFI submission callback. Sampling must be local and must not perform I/O.
pub trait CompletedSpanProcessor: std::fmt::Debug + Send + Sync {
    /// Processes one collected span on the collection worker.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) when the span cannot be processed.
    fn process(&self, span: CollectedSpan) -> Result<()>;
    /// Returns the sampling decision for a new root span, locally and without
    /// I/O.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) when no decision can be made.
    fn sample_root(
        &self,
        config: &PluginTelemetryConfig,
        request: &RootSpanRequest,
    ) -> Result<RootSpanDecision>;
}

impl ScopedMetricBackend for PluginTelemetry {
    fn register(&self, registration: &PluginMetricRegistration) -> Result<RegisteredMetric> {
        self.0.register_metric(registration)
    }
}

impl ScopedMetricEmitter {
    /// Returns the metric emitter of the current execution scope's plugin
    /// telemetry, or a disabled emitter when plugin metrics are off.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported) outside an attributed scope.
    pub fn current() -> Result<Self> {
        super::ExecutionScope::current_plugin_telemetry()
            .map(|binding| binding.metrics())
            .or_else(|| super::ExecutionScope::plugin_metrics_disabled().then(Self::disabled))
            .ok_or(super::TelemetryError::Unsupported(
                "unattributed plugin metric registration",
            ))
    }
}
