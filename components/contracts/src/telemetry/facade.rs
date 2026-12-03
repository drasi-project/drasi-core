// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Opt-in, backend-neutral facade adapter shared by the library and static SDK.
//! The host supplies the recorder and shares one context per recorder. This
//! module installs no globals and is not a plugin callback transport.

use super::{
    MetricKind, MetricRegistration, MetricRegistrationGuard, MetricRegistrationState, MetricUnit,
    RegistrationLimits, ResolvedTelemetry, Result, TelemetryError, TelemetryScope,
};
use metrics::{Counter, Gauge, Histogram, Key, Label, Level, Metadata, Recorder};
use std::sync::Arc;

const METADATA: Metadata<'static> = Metadata::new("drasi", Level::INFO, Some(module_path!()));

/// The definition of a plugin metric a component registers.
#[derive(Debug)]
pub struct PluginMetricDefinition<'a> {
    /// The last segment of the metric name.
    pub leaf: &'a str,
    /// The metric kind.
    pub kind: MetricKind,
    /// The metric unit.
    pub unit: MetricUnit,
    /// A description of the metric.
    pub description: &'a str,
}

/// A registered metric's recorder handle.
#[derive(Debug, Clone)]
pub enum RegisteredMetric {
    /// The metric is not collected; updates are discarded.
    Disabled,
    /// A counter.
    Counter(Counter),
    /// A gauge.
    Gauge(Gauge),
    /// A histogram.
    Histogram(Histogram),
}

impl RegisteredMetric {
    /// Returns the counter handle, or a no-op counter when disabled.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] when the metric is not a counter.
    pub fn counter(self) -> Result<Counter> {
        match self {
            Self::Disabled => Ok(Counter::noop()),
            Self::Counter(handle) => Ok(handle),
            _ => Err(TelemetryError::Invalid(
                "registered metric is not a counter".into(),
            )),
        }
    }

    /// Returns the gauge handle, or a no-op gauge when disabled.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] when the metric is not a gauge.
    pub fn gauge(self) -> Result<Gauge> {
        match self {
            Self::Disabled => Ok(Gauge::noop()),
            Self::Gauge(handle) => Ok(handle),
            _ => Err(TelemetryError::Invalid(
                "registered metric is not a gauge".into(),
            )),
        }
    }

    /// Returns the histogram handle, or a no-op histogram when disabled.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] when the metric is not a histogram.
    pub fn histogram(self) -> Result<Histogram> {
        match self {
            Self::Disabled => Ok(Histogram::noop()),
            Self::Histogram(handle) => Ok(handle),
            _ => Err(TelemetryError::Invalid(
                "registered metric is not a histogram".into(),
            )),
        }
    }
}

struct Context {
    recorder: Arc<dyn Recorder + Send + Sync>,
    registrations: MetricRegistrationState,
}

/// Clone this context into every graph and static SDK integration using its
/// recorder. Constructing another context is not a way to bypass conflicts.
/// Raw registration retains recorder semantics. Component code uses
/// `ScopedMetricEmitter` for generation-local accounting and revocation.
/// An optional host guard applies at the same shared acceptance boundary for
/// framework metrics and scoped plugin registrations, including handles.
#[derive(Clone)]
pub struct MetricRegistrationContext(Arc<Context>);

impl std::fmt::Debug for MetricRegistrationContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MetricRegistrationContext")
            .field("registrations", &self.0.registrations)
            .finish_non_exhaustive()
    }
}

impl MetricRegistrationContext {
    /// Creates a context with built-in validation only and no host guard.
    pub fn new(
        recorder: Arc<dyn Recorder + Send + Sync>,
        limits: RegistrationLimits,
    ) -> Result<Self> {
        Ok(Self(Arc::new(Context {
            recorder,
            registrations: MetricRegistrationState::new(limits)?,
        })))
    }

    /// Creates a context with a host-owned acceptance policy. Guard rejection
    /// leaves registration capacity unchanged and invokes no recorder callbacks.
    /// The guard runs under the registry lock as specified by
    /// [`MetricRegistrationGuard`]; recorder callbacks run only after release.
    pub fn new_with_guard(
        recorder: Arc<dyn Recorder + Send + Sync>,
        limits: RegistrationLimits,
        guard: Arc<dyn MetricRegistrationGuard>,
    ) -> Result<Self> {
        Ok(Self(Arc::new(Context {
            recorder,
            registrations: MetricRegistrationState::new_with_guard(limits, guard)?,
        })))
    }

    /// Returns the shared registry.
    pub fn registrations(&self) -> &MetricRegistrationState {
        &self.0.registrations
    }

    /// Registers a catalogue metric for a scope under the policy and returns its
    /// handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid or conflicting registration or
    /// at capacity.
    pub fn framework(
        &self,
        policy: &ResolvedTelemetry,
        scope: &TelemetryScope,
        name: &str,
        labels: impl IntoIterator<Item = (String, String)>,
    ) -> Result<RegisteredMetric> {
        if !policy.allows_metric(name) {
            return Ok(RegisteredMetric::Disabled);
        }
        self.register(MetricRegistration::framework(name, scope, labels)?)
    }

    /// Registers a plugin metric for a component scope under the policy and
    /// returns its handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid or conflicting registration or
    /// at capacity.
    pub fn plugin(
        &self,
        policy: &ResolvedTelemetry,
        scope: &TelemetryScope,
        plugin_kind: &str,
        definition: PluginMetricDefinition<'_>,
        labels: impl IntoIterator<Item = (String, String)>,
    ) -> Result<RegisteredMetric> {
        let name = format!("drasi.plugin.{plugin_kind}.{}", definition.leaf);
        if !policy.allows_metric(&name) {
            return Ok(RegisteredMetric::Disabled);
        }
        self.register(MetricRegistration::plugin(
            scope,
            plugin_kind,
            definition.leaf,
            definition.kind,
            definition.unit,
            definition.description,
            labels,
        )?)
    }

    pub(super) fn register(&self, registration: MetricRegistration) -> Result<RegisteredMetric> {
        self.0.registrations.register(&registration)?;
        let name = registration.name().to_owned();
        let key = Key::from_parts(
            name.clone(),
            registration
                .labels()
                .iter()
                .map(|(key, value)| Label::new(key.clone(), value.clone()))
                .collect::<Vec<_>>(),
        );
        let unit = registration.unit().facade_unit();
        let description = registration.description().to_owned().into();
        let recorder = &self.0.recorder;
        Ok(match registration.kind() {
            MetricKind::Counter => {
                recorder.describe_counter(name.into(), Some(unit), description);
                RegisteredMetric::Counter(recorder.register_counter(&key, &METADATA))
            }
            MetricKind::Gauge => {
                recorder.describe_gauge(name.into(), Some(unit), description);
                RegisteredMetric::Gauge(recorder.register_gauge(&key, &METADATA))
            }
            MetricKind::Histogram => {
                recorder.describe_histogram(name.into(), Some(unit), description);
                RegisteredMetric::Histogram(recorder.register_histogram(&key, &METADATA))
            }
        })
    }
}

#[cfg(test)]
mod tests;
