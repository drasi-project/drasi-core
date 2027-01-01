// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    BatchTraceParent, ExecutionContext, ExecutionScope, GraphTelemetry, TelemetryError,
    TelemetryScope, TELEMETRY_TARGET,
};
use drasi_contracts::{ComponentRole, ImplementationIdentity};
use metrics::{Counter, Gauge, Histogram};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::{poll_fn, Future},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};
use tokio::time::Instant;
use tracing::{field::Empty, Instrument, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ObservedOperation {
    Start,
    Stop,
    Reconfigure,
    Control,
    Reaction,
    ReactionBatch,
    ServiceWork,
}

impl ObservedOperation {
    const ALL: [Self; 7] = [
        Self::Start,
        Self::Stop,
        Self::Reconfigure,
        Self::Control,
        Self::Reaction,
        Self::ReactionBatch,
        Self::ServiceWork,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Reconfigure => "reconfigure",
            Self::Control => "control",
            Self::Reaction => "reaction",
            Self::ReactionBatch => "reaction_batch",
            Self::ServiceWork => "service_work",
        }
    }

    fn span_name(self) -> &'static str {
        match self {
            Self::Start => "component.start",
            Self::Stop => "component.stop",
            Self::Reconfigure => "component.reconfigure",
            Self::Control => "control.apply",
            Self::Reaction => "reaction.process",
            Self::ReactionBatch => "reaction.process_batch",
            Self::ServiceWork => "component.process",
        }
    }

    /// Whether the span of the operation counts it too. `ReactionWork` counts the work of a
    /// reaction, apart from its span.
    fn records_callback_metrics(self) -> bool {
        !matches!(self, Self::Reaction | Self::ReactionBatch)
    }

    /// Whether a component of `role` has the metrics of the operation.
    fn applies_to(self, role: ComponentRole) -> bool {
        match self {
            Self::Start | Self::Stop | Self::Reconfigure => true,
            Self::Control => false,
            Self::Reaction | Self::ReactionBatch => role == ComponentRole::Reaction,
            Self::ServiceWork => role == ComponentRole::Service,
        }
    }

    pub(super) fn error_kind(self) -> &'static str {
        match self {
            Self::Start | Self::Reconfigure | Self::Control => "configuration",
            Self::Stop | Self::Reaction | Self::ReactionBatch | Self::ServiceWork => "processing",
        }
    }
}

/// The kind of the error of a hook that has run out of its time.
const TIMEOUT: &str = "timeout";

#[derive(Debug, Clone, Default)]
pub(crate) struct OperationFields {
    pub input_count: Option<usize>,
    pub change_count: Option<usize>,
    pub completion: Option<&'static str>,
}

#[derive(Debug)]
struct OperationMetrics {
    calls: Counter,
    durations: [Histogram; 3],
    errors: Counter,
    /// It has run out of its time. Registered when that happens first.
    timeouts: OnceLock<Counter>,
}

/// What one object of a component has of telemetry, from its build to its end.
#[derive(Debug)]
pub(crate) struct ComponentObservations {
    /// The number of the object in the graph. One that comes back gets a new number.
    generation: AtomicU64,
    pub(super) config: GraphTelemetry,
    metrics: BTreeMap<ObservedOperation, OperationMetrics>,
    implementation: std::sync::OnceLock<Arc<str>>,
    up: Gauge,
    pub(super) lifetime: super::TelemetryLifetime,
    pub(super) plugins: Mutex<BTreeMap<String, super::PluginTelemetry>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<ComponentObservations>>> = const { RefCell::new(None) };
}

struct CurrentGuard(Option<Arc<ComponentObservations>>);

impl Drop for CurrentGuard {
    fn drop(&mut self) {
        CURRENT.with(|current| current.replace(self.0.take()));
    }
}

impl ComponentObservations {
    /// The observations of the active object of a component.
    pub(crate) fn new(config: GraphTelemetry, generation: u64) -> Arc<Self> {
        let lifetime = super::TelemetryLifetime::default();
        let observations = Self::with_lifetime(config, generation, lifetime);
        observations.update_up(false);
        observations
    }

    /// The observations of an object that is built beside the active one. They leave alone
    /// what the metrics say of the component.
    pub(super) fn beside(config: GraphTelemetry, generation: u64) -> Arc<Self> {
        Self::with_lifetime(config, generation, super::TelemetryLifetime::beside())
    }

    fn with_lifetime(
        config: GraphTelemetry,
        generation: u64,
        lifetime: super::TelemetryLifetime,
    ) -> Arc<Self> {
        // The catalogue says what each metric is.
        let counter = |name, labels| {
            let registered = config.register(name, labels).counter();
            registered.unwrap_or_else(|_| Counter::noop())
        };
        let mut metrics = BTreeMap::new();
        if config.policy().metrics_enabled()
            && config
                .scope()
                .and_then(TelemetryScope::component_id)
                .is_some()
        {
            let role = config.scope().and_then(TelemetryScope::role);
            for operation in ObservedOperation::ALL
                .into_iter()
                .filter(|operation| role.is_some_and(|role| operation.applies_to(role)))
            {
                let labels = vec![("operation".into(), operation.label().into())];
                let duration = |outcome: &str| {
                    let mut labels = labels.clone();
                    labels.push(("outcome".into(), outcome.into()));
                    config
                        .register(
                            drasi_contracts::telemetry::metric_names::COMPONENT_OPERATION_DURATION,
                            labels,
                        )
                        .histogram()
                        .unwrap_or_else(|_| Histogram::noop())
                };
                metrics.insert(
                    operation,
                    OperationMetrics {
                        calls: counter(
                            drasi_contracts::telemetry::metric_names::COMPONENT_CALLS,
                            labels.clone(),
                        ),
                        durations: [duration("success"), duration("error"), duration("cancelled")],
                        errors: errors_of(&config, operation, operation.error_kind()),
                        timeouts: OnceLock::new(),
                    },
                );
            }
        }
        let mut up = Gauge::noop();
        if config
            .scope()
            .and_then(TelemetryScope::component_id)
            .is_some()
        {
            up = config
                .register(
                    drasi_contracts::telemetry::metric_names::COMPONENT_UP,
                    vec![],
                )
                .gauge()
                .unwrap_or_else(|_| Gauge::noop());
        }
        Arc::new(Self {
            generation: AtomicU64::new(generation),
            config,
            metrics,
            implementation: std::sync::OnceLock::new(),
            up,
            lifetime,
            plugins: Mutex::new(BTreeMap::new()),
        })
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// The object is the active one of its component, and has this number from here on.
    pub(super) fn gets_the_number(&self, generation: u64) {
        self.generation.store(generation, Ordering::Release);
    }

    /// The object is the active one of its component from here on. The one before it has stepped
    /// back.
    pub(super) fn comes_forward(&self) {
        if let Err(error) = self.lifetime.comes_forward() {
            log::error!("Moving component telemetry: {error}");
        }
    }

    /// Another object of the component is the active one from here on.
    pub(super) fn steps_back(&self) {
        if let Err(error) = self.lifetime.steps_back() {
            log::error!("Moving component telemetry: {error}");
        }
    }

    pub(crate) fn current() -> Option<Arc<Self>> {
        CURRENT.with(|current| current.borrow().clone())
    }

    pub(crate) fn bind_implementation(
        &self,
        implementation: &ImplementationIdentity,
    ) -> Result<(), TelemetryError> {
        if let Err(name) = self.implementation.set(implementation.name.clone()) {
            if self.implementation.get() != Some(&name) {
                return Err(TelemetryError::Invalid(
                    "component implementation changed within a telemetry generation".into(),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn current_or_disabled() -> Arc<Self> {
        static DISABLED: std::sync::OnceLock<Arc<ComponentObservations>> =
            std::sync::OnceLock::new();
        Self::current().unwrap_or_else(|| {
            let disabled = DISABLED.get_or_init(|| Self::new(GraphTelemetry::default(), 0));
            disabled.clone()
        })
    }

    pub(super) fn start_work(&self, operation: ObservedOperation) -> Option<Instant> {
        let metrics = self.metrics.get(&operation)?;
        self.update(|| metrics.calls.increment(1));
        self.config
            .policy()
            .allows_metric(drasi_contracts::telemetry::metric_names::COMPONENT_OPERATION_DURATION)
            .then(Instant::now)
    }

    pub(super) fn finish_work(
        &self,
        operation: ObservedOperation,
        started: Option<Instant>,
        outcome: usize,
    ) {
        self.update(|| {
            if let Some(metrics) = self.metrics.get(&operation) {
                if let Some(started) = started {
                    metrics.durations[outcome].record(started.elapsed().as_secs_f64());
                }

                if outcome == 1 {
                    metrics.errors.increment(1);
                }
            }
        });
    }

    pub(crate) async fn scope<T>(self: &Arc<Self>, future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        poll_fn(|cx| self.in_scope(|| future.as_mut().poll(cx))).await
    }

    pub(super) fn in_scope<T>(self: &Arc<Self>, work: impl FnOnce() -> T) -> T {
        let _guard = CurrentGuard(CURRENT.with(|current| current.replace(Some(self.clone()))));
        work()
    }

    pub(crate) fn update_up(&self, up: bool) {
        self.update(|| self.up.set(f64::from(up)));
    }

    pub(crate) fn revoke(&self) {
        let mut was_active = false;
        if let Err(error) = self.lifetime.revoke(|| was_active = true) {
            log::error!("Revoking component telemetry: {error}");
        }
        if was_active {
            self.up.set(0.0);
        }
    }

    /// Counts for an object that has not ended. The recorder is code of the host, so nothing is
    /// locked while it is called. One controller says whether a component is up and ends its
    /// objects, so neither happens in the middle of the other. A count that comes with the end of
    /// the object is a count of the component.
    pub(super) fn update(&self, work: impl FnOnce()) {
        match self.lifetime.is_active() {
            Ok(true) => work(),
            Ok(false) => {}
            Err(error) => log::error!("Updating component telemetry: {error}"),
        }
    }

    pub(crate) fn begin(
        self: &Arc<Self>,
        operation: ObservedOperation,
        parent: &ExecutionContext,
        fields: OperationFields,
    ) -> Result<OperationObservation, TelemetryError> {
        self.begin_operation(operation, parent, fields, &[], false)
    }

    pub(crate) fn batch_operation<'a>(
        self: &Arc<Self>,
        operation: ObservedOperation,
        contexts: impl IntoIterator<Item = &'a ExecutionContext>,
        fields: OperationFields,
    ) -> Result<OperationObservation, TelemetryError> {
        let selected = if self.config.policy().allows_span(operation.span_name()) {
            BatchTraceParent::select(contexts, self.config.link_limits())
        } else {
            BatchTraceParent {
                parent: ExecutionContext::default(),
                links: vec![],
                links_truncated: false,
            }
        };
        self.begin_operation(
            operation,
            &selected.parent,
            fields,
            &selected.links,
            selected.links_truncated,
        )
    }

    // INVARIANT: only ratio sampling needs a local draw; UUID prefix
    #[allow(clippy::expect_used, clippy::unreachable)]
    fn begin_operation(
        self: &Arc<Self>,
        operation: ObservedOperation,
        parent: &ExecutionContext,
        fields: OperationFields,
        links: &[super::TraceContext],
        truncated: bool,
    ) -> Result<OperationObservation, TelemetryError> {
        let eligible =
            self.config.policy().allows_span(operation.span_name()) && self.lifetime.is_active()?;
        let sampled = !eligible
            || self.config.context_adapter().is_some()
            || self.config.policy().sampling().decide(
                parent.trace().map(|trace| trace.sampled()),
                |policy| {
                    let super::RootSampling::Ratio(ratio) = policy else {
                        unreachable!("only ratio sampling needs a local draw");
                    };
                    let random = uuid::Uuid::new_v4();
                    let value =
                        u64::from_be_bytes(random.as_bytes()[..8].try_into().expect("UUID prefix"));
                    ratio.value() == 1.0 || (value as f64) / (u64::MAX as f64) < ratio.value()
                },
            );
        let span = if eligible && sampled {
            operation_span(
                operation,
                self.config.scope(),
                self.implementation.get().map(|name| name.as_ref()),
                self.generation(),
                &fields,
                truncated,
            )
        } else {
            Span::none()
        };
        let mut context = parent.clone();
        if !span.is_disabled() {
            if let Some(adapter) = self.config.context_adapter() {
                adapter.prepare_operation(&span, parent, links, self.config.policy().sampling())?;
                let operation_context = adapter.span_context(&span);
                // Another layer can enable a span filtered out of the trace layer.
                if operation_context.trace().is_some() {
                    context = context.with_trace_from(&operation_context);
                }
            }
        }
        let record_metrics = operation.records_callback_metrics();
        if let Some(metrics) = self.metrics.get(&operation).filter(|_| record_metrics) {
            self.update(|| metrics.calls.increment(1));
        }
        let timed = record_metrics
            && self.metrics.contains_key(&operation)
            && self.config.policy().allows_metric(
                drasi_contracts::telemetry::metric_names::COMPONENT_OPERATION_DURATION,
            );
        let mut scope = ExecutionScope::capture()
            .with_context(context)
            .with_adapter(self.config.context_adapter().cloned());
        if ExecutionScope::current_component().is_none() {
            if let Some(identity) = self.config.scope() {
                scope = scope.with_component(identity.clone(), self.generation());
            }
        }
        Ok(OperationObservation {
            owner: self.clone(),
            operation,
            span,
            scope,
            started: timed.then(Instant::now),
            deadline: None,
            finished: false,
            record_metrics,
        })
    }
}

/// How often the operation has failed with an error of this kind.
fn errors_of(config: &GraphTelemetry, operation: ObservedOperation, kind: &str) -> Counter {
    let labels = vec![
        ("operation".into(), operation.label().into()),
        ("error_kind".into(), kind.into()),
    ];
    let name = drasi_contracts::telemetry::metric_names::ERRORS;
    let registered = config.register(name, labels).counter();
    registered.unwrap_or_else(|_| Counter::noop())
}

pub(crate) struct OperationObservation {
    owner: Arc<ComponentObservations>,
    operation: ObservedOperation,
    span: Span,
    scope: ExecutionScope,
    started: Option<Instant>,
    /// When the time of the hook is over.
    deadline: Option<Instant>,
    finished: bool,
    record_metrics: bool,
}

impl OperationObservation {
    /// The hook has until `deadline`. One that is cut then or later has run out of its time, and
    /// that is an error. One that is cut before was cancelled.
    pub(crate) fn until(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    // Control payloads can be large; keep their instrumentation out of caller state machines.
    pub(crate) fn run_control<T, E>(
        self,
        future: impl Future<Output = Result<T, E>>,
    ) -> std::pin::Pin<Box<impl Future<Output = Result<T, E>>>> {
        Box::pin(self.run(future))
    }

    pub(crate) fn record(&self, field: &str, value: impl tracing::Value) {
        self.span.record(field, value);
    }

    pub(crate) async fn run<T, E>(
        mut self,
        future: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let result = self
            .owner
            .scope(self.scope.scope(future.instrument(self.span.clone())))
            .await;
        self.finish(if result.is_ok() { 0 } else { 1 });
        result
    }

    pub(crate) fn finish(&mut self, outcome: usize) {
        self.ends(outcome, self.operation.error_kind());
    }

    /// `error_kind` is the kind of the error when it ends with one.
    fn ends(&mut self, outcome: usize, error_kind: &'static str) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.span
            .record("outcome", ["success", "error", "cancelled"][outcome]);
        if outcome == 1 {
            self.span.record("error_kind", error_kind);
        }
        self.owner.update(|| {
            if let Some(metrics) = self
                .owner
                .metrics
                .get(&self.operation)
                .filter(|_| self.record_metrics)
            {
                if let Some(started) = self.started {
                    metrics.durations[outcome].record(started.elapsed().as_secs_f64());
                }
                if outcome == 1 {
                    let (config, operation) = (&self.owner.config, self.operation);
                    let timeouts = || errors_of(config, operation, TIMEOUT);
                    let errors = match error_kind {
                        TIMEOUT => metrics.timeouts.get_or_init(timeouts),
                        _ => &metrics.errors,
                    };
                    errors.increment(1);
                }
            }
        });
    }
}

impl Drop for OperationObservation {
    /// The hook has panicked, or it was cut: because its time was over, or before that.
    fn drop(&mut self) {
        let is_late = self.deadline.is_some_and(|end| Instant::now() >= end);
        match std::thread::panicking() {
            true => self.finish(1),
            false if is_late => self.ends(1, TIMEOUT),
            false => self.finish(2),
        }
    }
}

// OpenTelemetry has signed integer attributes; u64 fields fall back to strings.
// INVARIANT: envelope/change collection lengths fit signed trace counts
#[allow(clippy::expect_used)]
fn trace_count(count: usize) -> i64 {
    i64::try_from(count).expect("envelope/change collection lengths fit signed trace counts")
}

fn operation_span(
    operation: ObservedOperation,
    scope: Option<&TelemetryScope>,
    kind: Option<&str>,
    generation: u64,
    fields: &OperationFields,
    truncated: bool,
) -> Span {
    macro_rules! span {
        ($name:literal) => {
            tracing::info_span!(target: TELEMETRY_TARGET, parent: None, $name,
                instance_id = scope.map(TelemetryScope::instance_id),
                graph_id = scope.map(TelemetryScope::graph_id),
                component_id = scope.and_then(TelemetryScope::component_id).map(|id| id.as_str()),
                component_kind = kind.or_else(|| scope.and_then(TelemetryScope::kind)),
                role = scope.and_then(TelemetryScope::role).map(|role| role.as_str()), generation,
                operation = operation.label(), outcome = Empty, error_kind = Empty,
                input_count = fields.input_count.map(trace_count),
                change_count = fields.change_count.map(trace_count),
                completion = fields.completion, links_truncated = truncated)
        };
    }
    match operation {
        ObservedOperation::Start => span!("component.start"),
        ObservedOperation::Stop => span!("component.stop"),
        ObservedOperation::Reconfigure => span!("component.reconfigure"),
        ObservedOperation::Control => span!("control.apply"),
        ObservedOperation::Reaction => span!("reaction.process"),
        ObservedOperation::ReactionBatch => span!("reaction.process_batch"),
        ObservedOperation::ServiceWork => span!("component.process"),
    }
}

#[cfg(test)]
mod tests;
