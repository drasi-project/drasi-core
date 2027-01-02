// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host gives an instance for its telemetry: a recorder that counts as a real one does, and a
//! subscriber that takes the spans. Neither writes anything to the outside.

use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc, Mutex,
};

use drasi_contracts::sync::MutexExt;
use drasi_lib::observability::{
    ComponentLogRuntime, ExecutionContext, LogPolicy, MetricRegistrationContext,
    RegistrationLimits, RootSampling, SamplingRatio, TelemetryError, TelemetryOptions,
    TelemetryProfile, TelemetrySettings, TraceContext, TraceContextAdapter, TraceContextGuard,
    TELEMETRY_TARGET,
};
use metrics::{
    Counter, Gauge, Histogram, HistogramFn, Key, KeyName, Metadata, Recorder, SharedString, Unit,
};
use tracing::{level_filters::LevelFilter, span::Id, Span, Subscriber};
use tracing_subscriber::{
    filter::Targets, layer::Context, prelude::*, registry::LookupSpan, Layer, Registry,
};

/// What an instance collects of its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collects {
    Nothing,
    Metrics,
    /// Metrics, and no push begins a trace.
    NoTrace,
    /// Metrics, and one push in a hundred begins a trace.
    OneTraceIn100,
    /// The same, and the sampler of the host decides, which is asked with a span for each push.
    HostSamples,
}

impl Collects {
    pub const ALL: [Self; 5] = [
        Self::Nothing,
        Self::Metrics,
        Self::NoTrace,
        Self::OneTraceIn100,
        Self::HostSamples,
    ];

    /// For the option `--with`.
    pub fn word(self) -> &'static str {
        match self {
            Self::Nothing => "off",
            Self::Metrics => "metrics",
            Self::NoTrace => "no-trace",
            Self::OneTraceIn100 => "one-in-100",
            Self::HostSamples => "host-samples",
        }
    }

    pub fn named(word: &str) -> Self {
        let named = Self::ALL.into_iter().find(|it| it.word() == word);
        named.unwrap_or_else(|| panic!("`--with` takes {:?}", Self::ALL.map(Self::word)))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Nothing => "off",
            Self::Metrics => "metrics",
            Self::NoTrace => "no trace sampled",
            Self::OneTraceIn100 => "1 trace in 100",
            Self::HostSamples => "1 in 100 by the host",
        }
    }

    pub fn telemetry(self, numbers: &Numbers) -> TelemetryOptions {
        let basic = TelemetrySettings::new(TelemetryProfile::Basic);
        let settings = match self {
            Self::Nothing => return TelemetryOptions::default(),
            Self::Metrics => basic.with_tracing(false),
            Self::NoTrace => basic.with_sampling(RootSampling::Never),
            Self::OneTraceIn100 | Self::HostSamples => {
                let ratio = SamplingRatio::new(0.01).expect("a part of all");
                basic.with_sampling(RootSampling::Ratio(ratio))
            }
        };
        let recorder = Arc::new(numbers.clone());
        let limits = RegistrationLimits::default();
        let context = MetricRegistrationContext::new(recorder, limits).expect("limits");
        let telemetry = TelemetryOptions::new(settings).with_metric_context(context);
        match self {
            Self::HostSamples => telemetry.with_context_adapter(Arc::<Sampler>::default()),
            _ => telemetry,
        }
    }

    /// A setting that does not do what its line says would measure nothing. `spans` is how many
    /// have ended for these records.
    pub fn is_what_it_says(self, numbers: &Numbers, records: u64, spans: u64) {
        assert_eq!(numbers.have_counted(), self != Self::Nothing, "{self:?}");
        let least = match self {
            Self::Nothing | Self::Metrics | Self::NoTrace => 0,
            Self::OneTraceIn100 => records / 200,
            Self::HostSamples => records,
        };
        assert!(
            spans >= least,
            "{self:?}: {spans} spans for {records} records"
        );
    }
}

/// The recorder of an instance. A counter and a gauge are one atomic number each, and a histogram
/// has one for each of its buckets.
#[derive(Clone, Default)]
pub struct Numbers(Arc<Mutex<Vec<Arc<AtomicU64>>>>);

impl Numbers {
    fn another(&self) -> Arc<AtomicU64> {
        let number = Arc::<AtomicU64>::default();
        self.0.lock_recover().push(number.clone());
        number
    }

    fn have_counted(&self) -> bool {
        let numbers = self.0.lock_recover();
        numbers.iter().any(|number| number.load(Relaxed) > 0)
    }
}

impl Recorder for Numbers {
    fn describe_counter(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
    fn describe_gauge(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
    fn describe_histogram(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}

    fn register_counter(&self, _: &Key, _: &Metadata<'_>) -> Counter {
        Counter::from_arc(self.another())
    }

    fn register_gauge(&self, _: &Key, _: &Metadata<'_>) -> Gauge {
        Gauge::from_arc(Arc::new(AtomicU64::new(0)))
    }

    fn register_histogram(&self, _: &Key, _: &Metadata<'_>) -> Histogram {
        Histogram::from_arc(Arc::<Buckets>::default())
    }
}

/// From a microsecond to some seconds, each twice as long as the one before, and the sum of all in
/// nanoseconds.
#[derive(Default)]
struct Buckets {
    counts: [AtomicU64; 24],
    sum: AtomicU64,
}

impl HistogramFn for Buckets {
    fn record(&self, seconds: f64) {
        let microseconds = (seconds * 1e6) as u64;
        let bucket = (u64::BITS - microseconds.leading_zeros()) as usize;
        let last = self.counts.len() - 1;
        self.counts[bucket.min(last)].fetch_add(1, Relaxed);
        self.sum.fetch_add((seconds * 1e9) as u64, Relaxed);
    }
}

/// How many spans have ended.
pub static SPANS: AtomicU64 = AtomicU64::new(0);

/// Takes each span of DrasiLib and forgets it.
struct Forgets;

impl<S: Subscriber> Layer<S> for Forgets {
    fn on_close(&self, _: Id, _: Context<'_, S>) {
        SPANS.fetch_add(1, Relaxed);
    }
}

/// Each setting has the subscriber, as in a host.
pub fn takes_the_spans() {
    let of_drasi = Targets::new().with_target(TELEMETRY_TARGET, LevelFilter::INFO);
    let subscriber = tracing_subscriber::registry().with(Forgets.with_filter(of_drasi));
    tracing::subscriber::set_global_default(subscriber).expect("the first one");
}

/// The adapter of a host whose sampler takes the ratio of the settings. What it knows of a span is
/// in the registry beside that span, as for the one of OpenTelemetry.
#[derive(Debug, Default)]
struct Sampler {
    spans: AtomicU64,
}

struct OfTheSpan(ExecutionContext);

impl Sampler {
    /// What the registry has beside this span.
    fn beside<T>(
        span: &Span,
        looks: impl FnOnce(&mut tracing_subscriber::registry::ExtensionsMut<'_>) -> T,
    ) -> Option<T> {
        span.with_subscriber(|(id, subscriber)| {
            let registry = subscriber.downcast_ref::<Registry>()?;
            let span = registry.span(id)?;
            let looked = looks(&mut span.extensions_mut());
            Some(looked)
        })?
    }
}

impl TraceContextAdapter for Sampler {
    fn enter(&self, _: &ExecutionContext) -> Box<dyn TraceContextGuard> {
        struct Nothing;
        impl TraceContextGuard for Nothing {}
        Box::new(Nothing)
    }

    fn current_context(&self) -> ExecutionContext {
        ExecutionContext::default()
    }

    fn span_context(&self, span: &Span) -> ExecutionContext {
        let of_it = Self::beside(span, |beside| {
            beside.get_mut::<OfTheSpan>().map(|it| it.0.clone())
        });
        of_it.flatten().unwrap_or_default()
    }

    fn set_parent(&self, span: &Span, parent: &ExecutionContext) -> Result<(), TelemetryError> {
        self.prepare_operation(span, parent, &[], RootSampling::Always)
    }

    fn add_link(&self, _: &Span, _: &TraceContext) -> Result<(), TelemetryError> {
        Ok(())
    }

    fn prepare_operation(
        &self,
        span: &Span,
        parent: &ExecutionContext,
        _: &[TraceContext],
        sampling: RootSampling,
    ) -> Result<(), TelemetryError> {
        let number = self.spans.fetch_add(1, Relaxed) + 1;
        let (trace, is_sampled) = match parent.trace() {
            Some(parent) => (parent.trace_id(), parent.sampled()),
            None => (
                u128::from(number).to_be_bytes(),
                match sampling {
                    RootSampling::Always => true,
                    RootSampling::Never => false,
                    RootSampling::Ratio(ratio) => {
                        number.is_multiple_of((1.0 / ratio.value()) as u64)
                    }
                },
            ),
        };
        let own = TraceContext::new(trace, number.to_be_bytes(), u8::from(is_sampled), None)?;
        Self::beside(span, |beside| {
            beside.replace(OfTheSpan(ExecutionContext::new(own)));
        });
        Ok(())
    }
}

pub fn no_logs() -> ComponentLogRuntime {
    let off = LogPolicy::new("off").expect("a policy");
    ComponentLogRuntime::new(off).expect("a log")
}
