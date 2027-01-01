// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    facade::{MetricRegistrationContext, RegisteredMetric},
    lifetime::{Place, TelemetryRetirement},
    MetricKind, MetricRegistration, MetricUnit, PluginMetricHandle, PluginMetricRegistration,
    PluginMetricUpdate, PluginTelemetryConfig, RegistrationLimits, Result, TelemetryDiagnostics,
    TelemetryError, TelemetryLifetime, TelemetryLoss, TelemetryRecord, TelemetryScope,
    MAX_PLUGIN_KIND_BYTES,
};
use crate::{sync::MutexExt, ComponentId, ComponentRole};
use metrics::{Counter, CounterFn, Gauge, GaugeFn, Histogram, HistogramFn};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

/// The registry behind a [`ScopedMetricEmitter`].
pub trait ScopedMetricBackend: std::fmt::Debug + Send + Sync {
    /// Registers a plugin metric and returns its recorder handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid or conflicting registration or
    /// at capacity.
    fn register(&self, registration: &PluginMetricRegistration) -> Result<RegisteredMetric>;
}

/// Explicit, cloneable component scope; never uses the ambient global recorder.
///
/// It finds the mistakes of an author itself: a wrong name, and a name that he gives to two
/// metrics. So a component with one fails in every host and in each test, also when nobody
/// collects its metrics, and not on the day that an operator turns metrics on.
#[derive(Debug, Clone)]
pub struct ScopedMetricEmitter {
    backend: Arc<dyn ScopedMetricBackend>,
    labels: Vec<(String, String)>,
    /// The metric that each name stands for, in every clone.
    named: Arc<Mutex<BTreeMap<String, Named>>>,
}

/// The kind, the unit and the names of the labels, which are the same in each series of a
/// metric.
type Named = (MetricKind, MetricUnit, BTreeSet<String>);

impl ScopedMetricEmitter {
    /// Returns an emitter whose metrics are all disabled.
    pub fn disabled() -> Self {
        #[derive(Debug)]
        struct Disabled;
        impl ScopedMetricBackend for Disabled {
            fn register(&self, _: &PluginMetricRegistration) -> Result<RegisteredMetric> {
                Ok(RegisteredMetric::Disabled)
            }
        }
        Self::new(Arc::new(Disabled))
    }
    /// Returns an emitter over a backend, without labels.
    pub fn new(backend: Arc<dyn ScopedMetricBackend>) -> Self {
        Self {
            backend,
            labels: Vec::new(),
            named: Arc::default(),
        }
    }

    /// Returns an emitter over the same backend with fixed labels.
    pub fn with_labels(&self, labels: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            backend: self.backend.clone(),
            labels: labels.into_iter().collect(),
            named: self.named.clone(),
        }
    }

    fn register(
        &self,
        leaf: &str,
        kind: MetricKind,
        unit: MetricUnit,
        description: &str,
    ) -> Result<RegisteredMetric> {
        let registration = PluginMetricRegistration {
            leaf: leaf.into(),
            kind,
            unit,
            description: description.into(),
            labels: self.labels.clone(),
        };
        check_form(&registration)?;
        self.names_one_metric(&registration)?;
        self.backend.register(&registration)
    }

    fn names_one_metric(&self, registration: &PluginMetricRegistration) -> Result<()> {
        let labels = registration.labels.iter().map(|(name, _)| name.clone());
        let this = (registration.kind, registration.unit, labels.collect());
        let mut named = self.named.lock_recover();
        match named.get(&registration.leaf) {
            Some(before) if *before != this => {
                return Err(TelemetryError::Conflict(registration.leaf.clone()));
            }
            // Names without end would fill the memory.
            None if named.len() < RegistrationLimits::default().definitions => {
                named.insert(registration.leaf.clone(), this);
            }
            _ => {}
        }
        Ok(())
    }

    /// Registers a counter and returns its handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid or conflicting registration or
    /// at capacity.
    pub fn counter(&self, leaf: &str, unit: MetricUnit, description: &str) -> Result<Counter> {
        self.register(leaf, MetricKind::Counter, unit, description)?
            .counter()
    }

    /// Registers a gauge and returns its handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid or conflicting registration or
    /// at capacity.
    pub fn gauge(&self, leaf: &str, unit: MetricUnit, description: &str) -> Result<Gauge> {
        self.register(leaf, MetricKind::Gauge, unit, description)?
            .gauge()
    }

    /// Registers a histogram and returns its handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid or conflicting registration or
    /// at capacity.
    pub fn histogram(&self, leaf: &str, unit: MetricUnit, description: &str) -> Result<Histogram> {
        self.register(leaf, MetricKind::Histogram, unit, description)?
            .histogram()
    }
}

/// Checks the name, the labels and the description of a metric for every host with the limits
/// that a host has by default, and for the longest kind of a component.
///
/// # Errors
///
/// Returns [`TelemetryError::Invalid`] with the name of the metric.
fn check_form(registration: &PluginMetricRegistration) -> Result<()> {
    let of_some_component = || {
        registration.validate()?;
        let scope = TelemetryScope::graph("instance", "graph")?
            .component(ComponentId::predictable([]), ComponentRole::Source);
        MetricRegistration::plugin(
            &scope,
            &"k".repeat(MAX_PLUGIN_KIND_BYTES),
            &registration.leaf,
            registration.kind,
            registration.unit,
            registration.description.clone(),
            registration.labels.clone(),
        )?
        .validate(&RegistrationLimits::default())
    };
    of_some_component().map_err(|error| {
        let why = match error {
            TelemetryError::Invalid(why) => why,
            other => other.to_string(),
        };
        TelemetryError::Invalid(format!("metric '{}': {why}", registration.leaf))
    })
}

type Series = (String, Vec<(String, String)>);

#[derive(Debug, Default)]
struct Registrations {
    series: BTreeMap<Series, (PluginMetricHandle, MetricKind, MetricUnit)>,
    handles: BTreeMap<PluginMetricHandle, Instrument>,
}

/// Host/static implementation. Callbacks delegate to this same accounting.
#[derive(Debug)]
pub struct LocalMetricBinding {
    context: Option<MetricRegistrationContext>,
    config: Arc<PluginTelemetryConfig>,
    lifetime: TelemetryLifetime,
    diagnostics: TelemetryDiagnostics,
    registrations: Mutex<Registrations>,
}

impl LocalMetricBinding {
    /// Returns a binding for one component's plugin metrics.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for an invalid configuration or enabled
    /// metrics without a recorder context.
    pub fn new(
        context: Option<MetricRegistrationContext>,
        config: Arc<PluginTelemetryConfig>,
        lifetime: TelemetryLifetime,
        diagnostics: TelemetryDiagnostics,
    ) -> Result<Arc<Self>> {
        config.validate()?;
        if config.metrics && context.is_none() {
            return Err(TelemetryError::Invalid(
                "enabled scoped metrics require a host recorder".into(),
            ));
        }
        Ok(Arc::new(Self {
            context,
            config,
            lifetime,
            diagnostics,
            registrations: Mutex::new(Registrations::default()),
        }))
    }

    /// Returns an emitter that registers through this binding.
    pub fn emitter(self: &Arc<Self>) -> ScopedMetricEmitter {
        ScopedMetricEmitter::new(self.clone())
    }

    /// Registers a plugin metric and returns its handle, or `None` when the metric
    /// is not collected; the same series returns the same handle.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] after retirement, for an invalid or
    /// conflicting registration, or at capacity.
    pub fn register_handle(
        &self,
        request: &PluginMetricRegistration,
    ) -> Result<Option<PluginMetricHandle>> {
        if !self.config.allows_metric(&request.leaf) {
            return Ok(None);
        }
        self.lifetime.with_place(|place| {
            request.validate()?;
            let registration = MetricRegistration::plugin(
                &self.config.scope,
                &self.config.plugin_kind,
                &request.leaf,
                request.kind,
                request.unit,
                request.description.clone(),
                request.labels.clone(),
            )?;
            let key = (
                registration.name().to_owned(),
                registration.labels().to_vec(),
            );
            let mut registrations = self.registrations.lock_checked("telemetry registrations")?;
            if let Some((handle, kind, unit)) = registrations.series.get(&key) {
                if *kind != request.kind || *unit != request.unit {
                    return Err(TelemetryError::Conflict(registration.name().into()));
                }
                return Ok(Some(*handle));
            }
            if registrations.handles.len() >= self.config.limits.metric_handles {
                return Err(TelemetryError::Capacity("scoped metric handles"));
            }
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let token = NEXT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .map_err(|_| TelemetryError::Capacity("metric handle tokens"))?;
            let context = self
                .context
                .as_ref()
                .ok_or_else(|| TelemetryError::Invalid("scoped recorder is unavailable".into()))?;
            let metric = context.register(registration)?;
            let common = MetricOwner {
                lifetime: self.lifetime.clone(),
                diagnostics: self.diagnostics.clone(),
            };
            let instrument = match metric {
                RegisteredMetric::Counter(raw) => Instrument::Counter(Arc::new(ScopedCounter {
                    raw,
                    local: Mutex::new(0),
                    common,
                })),
                RegisteredMetric::Gauge(raw) => {
                    if place == Place::InFront {
                        raw.set(0.0);
                    }
                    let gauge = Arc::new(ScopedGauge {
                        raw,
                        value: Mutex::new(0.0),
                        common,
                    });
                    let listener: Arc<dyn TelemetryRetirement> = gauge.clone();
                    self.lifetime.on_retire(Arc::downgrade(&listener))?;
                    Instrument::Gauge(gauge)
                }
                RegisteredMetric::Histogram(raw) => {
                    Instrument::Histogram(Arc::new(ScopedHistogram {
                        raw,
                        unit: request.unit,
                        common,
                    }))
                }
                RegisteredMetric::Disabled => {
                    return Err(TelemetryError::Invalid(
                        "enabled registration returned no instrument".into(),
                    ))
                }
            };
            let handle = PluginMetricHandle(token);
            registrations
                .series
                .insert(key, (handle, request.kind, request.unit));
            registrations.handles.insert(handle, instrument);
            Ok(Some(handle))
        })
    }

    /// Records an update of a metric registered through this binding.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Invalid`] for an invalid update or a handle of
    /// another binding.
    pub fn update(&self, update: PluginMetricUpdate) -> Result<()> {
        update.validate()?;
        let instrument = self
            .registrations
            .lock_checked("telemetry registrations")?
            .handles
            .get(&update.handle())
            .cloned()
            .ok_or_else(|| {
                TelemetryError::Invalid("metric handle does not belong to this binding".into())
            })?;
        instrument.update(update)
    }

    /// Returns the number of registered handles.
    ///
    /// # Errors
    ///
    /// Returns [`TelemetryError::Poisoned`] if the registry lock was poisoned.
    #[cfg(test)]
    pub(crate) fn handle_count(&self) -> Result<usize> {
        Ok(self
            .registrations
            .lock_checked("telemetry registrations")?
            .handles
            .len())
    }
}

impl ScopedMetricBackend for LocalMetricBinding {
    fn register(&self, registration: &PluginMetricRegistration) -> Result<RegisteredMetric> {
        let Some(handle) = self.register_handle(registration)? else {
            return Ok(RegisteredMetric::Disabled);
        };
        self.registrations
            .lock_checked("telemetry registrations")?
            .handles
            .get(&handle)
            .map(Instrument::facade)
            .ok_or_else(|| {
                TelemetryError::Invalid("registered metric handle is unavailable".into())
            })
    }
}

#[derive(Debug, Clone)]
enum Instrument {
    Counter(Arc<ScopedCounter>),
    Gauge(Arc<ScopedGauge>),
    Histogram(Arc<ScopedHistogram>),
}

impl Instrument {
    fn facade(&self) -> RegisteredMetric {
        match self {
            Self::Counter(counter) => RegisteredMetric::Counter(Counter::from_arc(counter.clone())),
            Self::Gauge(gauge) => RegisteredMetric::Gauge(Gauge::from_arc(gauge.clone())),
            Self::Histogram(histogram) => {
                RegisteredMetric::Histogram(Histogram::from_arc(histogram.clone()))
            }
        }
    }

    fn update(&self, update: PluginMetricUpdate) -> Result<()> {
        match (self, update) {
            (Self::Counter(counter), PluginMetricUpdate::CounterIncrement { value, .. }) => {
                counter.update(value, false)
            }
            (Self::Counter(counter), PluginMetricUpdate::CounterAbsolute { value, .. }) => {
                counter.update(value, true)
            }
            (Self::Gauge(gauge), PluginMetricUpdate::GaugeSet { value, .. }) => {
                gauge.update(value, GaugeOperation::Set)
            }
            (Self::Gauge(gauge), PluginMetricUpdate::GaugeIncrement { value, .. }) => {
                gauge.update(value, GaugeOperation::Increment)
            }
            (Self::Gauge(gauge), PluginMetricUpdate::GaugeDecrement { value, .. }) => {
                gauge.update(value, GaugeOperation::Decrement)
            }
            (Self::Histogram(histogram), PluginMetricUpdate::HistogramRecord { value, .. }) => {
                histogram.update(value)
            }
            _ => Err(TelemetryError::Invalid(
                "metric operation does not match instrument type".into(),
            )),
        }
    }
}

#[derive(Debug)]
struct MetricOwner {
    lifetime: TelemetryLifetime,
    diagnostics: TelemetryDiagnostics,
}

impl MetricOwner {
    fn observe(&self, result: Result<()>) {
        if result.is_err() {
            self.diagnostics.record(TelemetryLoss::Metric);
        }
    }
}

#[derive(Debug)]
struct ScopedCounter {
    raw: Counter,
    local: Mutex<u64>,
    common: MetricOwner,
}

impl ScopedCounter {
    fn update(&self, value: u64, absolute: bool) -> Result<()> {
        self.common.lifetime.with_active(|| {
            let mut local = self.local.lock_checked("telemetry local")?;
            let delta = if absolute {
                value.saturating_sub(*local)
            } else {
                value
            };
            let next = local
                .checked_add(delta)
                .ok_or_else(|| TelemetryError::Invalid("scoped counter overflow".into()))?;
            if delta != 0 {
                self.raw.increment(delta);
            }
            *local = next;
            Ok(())
        })
    }
}

impl CounterFn for ScopedCounter {
    fn increment(&self, value: u64) {
        self.common.observe(self.update(value, false));
    }
    fn absolute(&self, value: u64) {
        self.common.observe(self.update(value, true));
    }
}

enum GaugeOperation {
    Set,
    Increment,
    Decrement,
}

#[derive(Debug)]
struct ScopedGauge {
    raw: Gauge,
    /// What the object says. `raw` has it while the object is the active one.
    value: Mutex<f64>,
    common: MetricOwner,
}

impl ScopedGauge {
    fn update(&self, value: f64, operation: GaugeOperation) -> Result<()> {
        self.common.lifetime.with_place(|place| {
            if !value.is_finite() {
                return Err(TelemetryError::Invalid("non-finite gauge update".into()));
            }
            let mut says = self.value.lock_checked("telemetry gauge")?;
            match operation {
                GaugeOperation::Set => *says = value,
                GaugeOperation::Increment => *says += value,
                GaugeOperation::Decrement => *says -= value,
            }
            if place == Place::InFront {
                match operation {
                    GaugeOperation::Set => self.raw.set(value),
                    GaugeOperation::Increment => self.raw.increment(value),
                    GaugeOperation::Decrement => self.raw.decrement(value),
                }
            }
            Ok(())
        })
    }
}
impl GaugeFn for ScopedGauge {
    fn set(&self, value: f64) {
        self.common.observe(self.update(value, GaugeOperation::Set));
    }
    fn increment(&self, value: f64) {
        self.common
            .observe(self.update(value, GaugeOperation::Increment));
    }
    fn decrement(&self, value: f64) {
        self.common
            .observe(self.update(value, GaugeOperation::Decrement));
    }
}
impl TelemetryRetirement for ScopedGauge {
    fn moves(&self, from: Place, to: Place) {
        if to == Place::InFront {
            self.raw.set(*self.value.lock_recover());
        } else if from == Place::InFront {
            self.raw.set(0.0);
        }
    }
}

#[derive(Debug)]
struct ScopedHistogram {
    raw: Histogram,
    unit: MetricUnit,
    common: MetricOwner,
}
impl ScopedHistogram {
    fn update(&self, value: f64) -> Result<()> {
        self.common.lifetime.with_active(|| {
            if !value.is_finite() || (self.unit == MetricUnit::Seconds && value < 0.0) {
                return Err(TelemetryError::Invalid(
                    "invalid histogram observation".into(),
                ));
            }
            self.raw.record(value);
            Ok(())
        })
    }
}
impl HistogramFn for ScopedHistogram {
    fn record(&self, value: f64) {
        self.common.observe(self.update(value));
    }
}
