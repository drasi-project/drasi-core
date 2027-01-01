// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the metrics say of the data of a graph: the records, the changes, the steps, the loads,
//! the refused pushes and the failures of each component.
//!
//! Each number goes up at one boundary, and each boundary has one owner:
//!
//! - The runner moves the records. So it alone knows when a step has ended, what was sent, which
//!   push was refused, and who is slow, lost its place or began again. It tells this to
//!   [`FlowCounters`], which is the [`Watcher`] of its graph, when its lock is open.
//! - The engine hears why the work of a component has failed ([`Failure`]), and passes it on
//!   ([`FlowCounters::failed`]). The runner tells its watcher nothing of a `run` that ends with
//!   an error.
//! - The hooks belong to [`super::ComponentObservations`]: their calls, their times and their
//!   failures. A hook that fails gives no [`Failure`], so no failure is counted twice. The runner
//!   calls one of them too, `settings_changed` of an object that works. The engine hears the
//!   answer and passes it on ([`FlowCounters::reconfigured`]), and it counts in the same series.
//! - What a component says of its own work comes from that component (`worker`,
//!   `plugin_telemetry`).
//!
//! Example: one order that is big. `orders` has sent one record with one new item. `big-orders`
//! has processed it in one step and has sent one, and `email` has processed that in one step.
//!
//! The runner asks who hears of a component when it gets the component, and the answer has a
//! handle for each of its ports ([`ComponentCounters`]). After that a record costs its adds: no
//! lookup, no lock and no allocation. What most components never have is registered when it
//! first counts.
//!
//! A counter belongs to the component and not to its object. It goes on when the component gets
//! a new object, and when it begins again and its own numbers begin at 0 (B7).

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use drasi_contracts::{
    sync::MutexExt as _,
    telemetry::{metric_names, ScopedComponent, TelemetryScope},
    ComponentId, ComponentRole,
};
use drasi_graph_runner::{
    ComponentWatcher, Failure, LoadOutcome, Moment, ReaderOf, Refusal, StepOutcome, Watched,
    Watcher,
};
use metrics::{Counter, Histogram};

use super::{operations::ObservedOperation, GraphTelemetry};

/// The counters of the data of one graph.
pub(crate) struct FlowCounters {
    telemetry: GraphTelemetry,
    /// The role and the kind of each component of the graph, which the runner does not know.
    described: Mutex<BTreeMap<ComponentId, ScopedComponent>>,
    /// The counters of each component that the runner has.
    counters: Mutex<BTreeMap<ComponentId, Arc<ComponentCounters>>>,
    has_ended: Arc<AtomicBool>,
}

impl FlowCounters {
    /// None when the graph collects no metrics: then the runner has no watcher.
    pub(crate) fn of(telemetry: &GraphTelemetry) -> Option<Arc<Self>> {
        let collects = telemetry.policy().metrics_enabled() && telemetry.metric_context().is_some();
        collects.then(|| {
            Arc::new(Self {
                // A task that a component left behind can keep the runner.
                telemetry: telemetry.without_the_components(),
                described: Mutex::default(),
                counters: Mutex::default(),
                has_ended: Arc::default(),
            })
        })
    }

    /// The graph has these components now. It says so before the runner gets a new one.
    pub(crate) fn describes(&self, components: impl IntoIterator<Item = ScopedComponent>) {
        let components = components.into_iter().map(|it| (it.id.clone(), it));
        *self.described.lock_recover() = components.collect();
    }

    fn of_component(&self, component: &ComponentId) -> Option<Arc<ComponentCounters>> {
        self.counters.lock_recover().get(component).cloned()
    }

    /// The work of the component has failed. One failure is one error. `loads`: it did not have
    /// all of its starting data.
    pub(crate) fn failed(&self, component: &ComponentId, failure: &Failure, loads: bool) {
        if let Some(counters) = self.of_component(component) {
            counters.failed(failure, loads);
        }
    }

    /// The component was to take new settings, and `is_taken` says whether it has them. `took` is
    /// the time of the hook. None: the settings have no value, so no hook was called.
    pub(crate) fn reconfigured(
        &self,
        component: &ComponentId,
        is_taken: bool,
        took: Option<Duration>,
    ) {
        if let Some(counters) = self.of_component(component) {
            counters.reconfigured(is_taken, took);
        }
    }

    /// The runner has forgotten the component.
    pub(crate) fn forgets(&self, component: &ComponentId) {
        // Its handles are code of the host, and the lock is open when they go.
        let gone = self.counters.lock_recover().remove(component);
        drop(gone);
    }

    /// The telemetry of the graph ends. A task that a component left behind can still have a push
    /// refused, and nobody counts it.
    pub(crate) fn ends(&self) {
        self.has_ended.store(true, Ordering::Release);
    }
}

impl Watcher for FlowCounters {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let component = self.described.lock_recover().get(of.component).cloned()?;
        let counters = Arc::new(ComponentCounters::new(
            Series(self.telemetry.component(component)),
            of,
            self.has_ended.clone(),
        ));
        let id = of.component.clone();
        let before = self.counters.lock_recover().insert(id, counters.clone());
        drop(before);
        Some(counters)
    }
}

/// Registers the series of one component.
struct Series(GraphTelemetry);

impl Series {
    fn has_steps(&self) -> bool {
        matches!(
            self.0.scope().and_then(TelemetryScope::role),
            Some(ComponentRole::ContinuousModel | ComponentRole::Reaction)
        )
    }

    fn counter(&self, name: &str, labels: &[(&str, &str)]) -> Counter {
        let registered = self.0.register(name, owned(labels)).counter();
        // The catalogue says that it is one.
        registered.unwrap_or_else(|_| Counter::noop())
    }

    fn histogram(&self, name: &str, labels: &[(&str, &str)]) -> Histogram {
        let registered = self.0.register(name, owned(labels)).histogram();
        registered.unwrap_or_else(|_| Histogram::noop())
    }

    fn calls(&self, operation: &str) -> Calls {
        let of_the_operation = ("operation", operation);
        let duration = |outcome| {
            let labels = [of_the_operation, ("outcome", outcome)];
            self.histogram(metric_names::COMPONENT_OPERATION_DURATION, &labels)
        };
        Calls {
            calls: self.counter(metric_names::COMPONENT_CALLS, &[of_the_operation]),
            durations: ["success", "error", "cancelled"].map(duration),
        }
    }
}

fn owned(labels: &[(&str, &str)]) -> Vec<(String, String)> {
    let labels = labels.iter();
    labels
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

/// The calls of one operation of a component, and how long each took.
struct Calls {
    calls: Counter,
    /// By [`Outcome`].
    durations: [Histogram; 3],
}

impl Calls {
    fn ended(&self, outcome: Outcome, took: Duration) {
        self.calls.increment(1);
        self.took(outcome, took);
    }

    fn took(&self, outcome: Outcome, took: Duration) {
        self.durations[outcome as usize].record(took.as_secs_f64());
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Success,
    Error,
    Cancelled,
}

impl From<StepOutcome> for Outcome {
    fn from(outcome: StepOutcome) -> Self {
        match outcome {
            StepOutcome::Done => Self::Success,
            StepOutcome::Failed => Self::Error,
            StepOutcome::Undone => Self::Cancelled,
        }
    }
}

impl From<LoadOutcome> for Outcome {
    fn from(outcome: LoadOutcome) -> Self {
        match outcome {
            LoadOutcome::Done => Self::Success,
            LoadOutcome::Failed => Self::Error,
            LoadOutcome::GivenUp => Self::Cancelled,
        }
    }
}

/// What most components never have. It is registered when it first counts.
struct Rarely<T>(OnceLock<T>);

impl<T> Rarely<T> {
    fn new() -> Self {
        Self(OnceLock::new())
    }

    /// The recorder is code of the host and can ask the graph, so no lock is held while it
    /// registers. Two tasks that come first at the same time both do it: that is one series.
    fn get(&self, registers: impl FnOnce() -> T) -> &T {
        if let Some(registered) = self.0.get() {
            return registered;
        }
        let registered = registers();
        self.0.get_or_init(|| registered)
    }
}

/// How often the reader was slow at its input, or lost its place there, and the sender that it read
/// from then. The input can have another one later.
struct OfItsSender(Mutex<Option<(ComponentId, Arc<str>, Counter)>>);

impl OfItsSender {
    fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// No lock is held while the recorder is called, as in [`Rarely::get`].
    fn get(&self, of: &ReaderOf, registers: impl FnOnce() -> Counter) -> Counter {
        let known = match &*self.0.lock_recover() {
            Some((sender, port, counter)) if *sender == of.sender && *port == of.sender_port => {
                Some(counter.clone())
            }
            _ => None,
        };
        known.unwrap_or_else(|| {
            let counter = registers();
            let new = (of.sender.clone(), of.sender_port.clone(), counter.clone());
            let old = self.0.lock_recover().replace(new);
            drop(old);
            counter
        })
    }
}

/// The counters of an IN port.
struct Input {
    name: Arc<str>,
    records: Counter,
    /// The changes of its steps, and those of its starting data.
    steady: Counter,
    bootstrap: Rarely<Counter>,
    slow: OfItsSender,
    places_lost: OfItsSender,
}

/// The counters of an OUT port.
struct Output {
    name: Arc<str>,
    records: Counter,
    adds: Counter,
    updates: Counter,
    deletes: Counter,
    refused: Refused,
}

/// The refused pushes of one port, by [`reason_of`].
type Refused = [Rarely<Counter>; 7];

/// The word for a refusal, and its place in [`Refused`].
fn reason_of(refusal: Refusal) -> (usize, &'static str) {
    match refusal {
        Refusal::SwitchedOff => (0, "switched_off"),
        Refusal::NotRunning => (1, "not_running"),
        // The contract refuses a second push to a port before the graph hears of it.
        Refusal::Transform | Refusal::Schema | Refusal::SecondPush => (2, "does_not_fit"),
        Refusal::NoSuchPort => (3, "no_such_port"),
        Refusal::WrongPosition => (4, "wrong_position"),
        Refusal::NotStorable => (5, "not_storable"),
        Refusal::Store => (6, "store"),
    }
}

/// The counters of the data of one component. Each list of ports is in the order of [`Watched`],
/// so a [`Moment`] says the place of its port there.
struct ComponentCounters {
    series: Series,
    has_ended: Arc<AtomicBool>,
    inputs: Vec<Input>,
    outputs: Vec<Output>,
    /// None for a component that has no steps.
    step: Option<Calls>,
    load: Rarely<Calls>,
    commit: Rarely<Calls>,
    reconfigure: Rarely<Calls>,
    late: Rarely<Counter>,
    restarts: Rarely<Counter>,
    notices: Rarely<Counter>,
    /// The refusals that name no port of the component.
    refused: Refused,
}

impl ComponentCounters {
    fn new(series: Series, of: &Watched<'_>, has_ended: Arc<AtomicBool>) -> Self {
        let input = |name: &Arc<str>| {
            let port = ("port", &**name);
            Input {
                name: name.clone(),
                records: series.counter(metric_names::COMPONENT_INPUTS_PROCESSED, &[port]),
                steady: series.counter(
                    metric_names::COMPONENT_CHANGES_PROCESSED,
                    &[port, ("phase", "steady")],
                ),
                bootstrap: Rarely::new(),
                slow: OfItsSender::new(),
                places_lost: OfItsSender::new(),
            }
        };
        let output = |name: &Arc<str>| {
            let port = ("port", &**name);
            let changes = |kind| {
                let labels = [port, ("change_kind", kind)];
                series.counter(metric_names::COMPONENT_CHANGES_EMITTED, &labels)
            };
            Output {
                name: name.clone(),
                records: series.counter(metric_names::COMPONENT_OUTPUTS_EMITTED, &[port]),
                adds: changes("add"),
                updates: changes("update"),
                deletes: changes("delete"),
                refused: std::array::from_fn(|_| Rarely::new()),
            }
        };
        let (inputs, outputs) = (of.in_ports.iter(), of.out_ports.iter());
        Self {
            inputs: inputs.map(input).collect(),
            outputs: outputs.map(output).collect(),
            step: series.has_steps().then(|| series.calls("step")),
            load: Rarely::new(),
            commit: Rarely::new(),
            reconfigure: Rarely::new(),
            late: Rarely::new(),
            restarts: Rarely::new(),
            notices: Rarely::new(),
            refused: std::array::from_fn(|_| Rarely::new()),
            series,
            has_ended,
        }
    }

    /// A load is one operation, whatever fails in it, and it has ended as `error` then. Else,
    /// where a failure does not say what the component did, it was in a step. One that has no
    /// steps was in its `run`.
    fn failed(&self, failure: &Failure, loads: bool) {
        let step = if loads { "load" } else { "step" };
        let work = match self.step.is_some() {
            true => step,
            false => "run",
        };
        let (error_kind, operation) = match failure {
            Failure::Run(_) => ("processing", "run"),
            Failure::Step { .. } => ("processing", step),
            Failure::StartingData { .. } => ("dependency", "load"),
            // The store was to be emptied for a new beginning.
            Failure::Index(_) => ("storage", "load"),
            Failure::State(_) => ("storage", work),
            Failure::Panicked(_) => ("processing", work),
            Failure::LostItsPlace(_) => ("too_slow", step),
            Failure::Runner(_) => ("other", work),
        };
        self.one_error(operation, error_kind);
    }

    fn one_error(&self, operation: &str, error_kind: &str) {
        let labels = [("operation", operation), ("error_kind", error_kind)];
        let errors = self.series.counter(metric_names::ERRORS, &labels);
        errors.increment(1);
    }

    fn reconfigured(&self, is_taken: bool, took: Option<Duration>) {
        let operation = ObservedOperation::Reconfigure;
        let calls = || self.series.calls(operation.label());
        let calls = self.reconfigure.get(calls);
        calls.calls.increment(1);
        let outcome = match is_taken {
            true => Outcome::Success,
            false => Outcome::Error,
        };
        if let Some(took) = took {
            calls.took(outcome, took);
        }
        if !is_taken {
            self.one_error(operation.label(), operation.error_kind());
        }
    }

    fn refused(&self, port: Option<&str>, refusal: Refusal) {
        let named = port.and_then(|port| self.outputs.iter().find(|it| *it.name == *port));
        // A name that is no port of the component comes from an author, and is no label.
        let (port, refused) = match named {
            Some(port) => (&*port.name, &port.refused),
            None => ("none", &self.refused),
        };
        let (place, reason) = reason_of(refusal);
        let labels = [("port", port), ("reason", reason)];
        let registers = || {
            let name = metric_names::COMPONENT_PUSHES_REFUSED;
            self.series.counter(name, &labels)
        };
        refused[place].get(registers).increment(1);
    }

    /// The commit of a step or of a part of a load. It has the outcome of that, because the runner
    /// tells no other.
    fn committed(&self, outcome: Outcome, took: Duration) {
        let commit = self.commit.get(|| self.series.calls("commit"));
        commit.ended(outcome, took);
    }

    /// The reader was slow at this input, or lost its place there.
    fn is_behind(&self, name: &str, of: &ReaderOf, which: impl FnOnce(&Input) -> &OfItsSender) {
        if let Some(input) = self.inputs.get(of.port) {
            let labels = [
                ("port", &*input.name),
                ("from_component_id", of.sender.as_str()),
                ("from_port", &*of.sender_port),
            ];
            let counter = which(input).get(of, || self.series.counter(name, &labels));
            counter.increment(1);
        }
    }

    fn one_more(&self, counter: &Rarely<Counter>, name: &str) {
        let counter = counter.get(|| self.series.counter(name, &[]));
        counter.increment(1);
    }
}

impl ComponentWatcher for ComponentCounters {
    fn sees(&self, moment: Moment<'_>) {
        if self.has_ended.load(Ordering::Acquire) {
            return;
        }
        match moment {
            Moment::Processed {
                port,
                notice,
                late,
                step,
                changes,
            } => {
                if late {
                    self.one_more(&self.late, metric_names::COMPONENT_LATE_RECORDS);
                }
                // C10: a notice is no input.
                if let Some(input) = self.inputs.get(port).filter(|_| !notice) {
                    input.records.increment(1);
                    // B4: the component never saw a record that its starting data had.
                    if step {
                        input.steady.increment(changes);
                    }
                }
            }
            Moment::Sent { port, changes } => {
                if let Some(output) = self.outputs.get(port) {
                    output.records.increment(1);
                    for (counter, changes) in [
                        (&output.adds, changes.inserts),
                        (&output.updates, changes.updates),
                        (&output.deletes, changes.deletes),
                    ] {
                        if changes > 0 {
                            counter.increment(changes);
                        }
                    }
                }
            }
            Moment::StepEnded {
                outcome,
                took,
                commit,
                ..
            } => {
                if let Some(step) = &self.step {
                    step.ended(outcome.into(), took);
                }
                if let Some(took) = commit {
                    self.committed(outcome.into(), took);
                }
            }
            Moment::LoadWentOn {
                port,
                changes,
                commit,
            } => {
                if let Some(input) = self.inputs.get(port) {
                    let labels = [("port", &*input.name), ("phase", "bootstrap")];
                    let registers = || {
                        let name = metric_names::COMPONENT_CHANGES_PROCESSED;
                        self.series.counter(name, &labels)
                    };
                    input.bootstrap.get(registers).increment(changes);
                }
                if let Some(took) = commit {
                    self.committed(Outcome::Success, took);
                }
            }
            Moment::LoadEnded { outcome, took } => {
                let load = self.load.get(|| self.series.calls("load"));
                load.ended(outcome.into(), took);
            }
            Moment::PushRefused { port, reason } => self.refused(port, reason),
            Moment::BeganAgain => self.one_more(&self.restarts, metric_names::COMPONENT_RESTARTS),
            Moment::NoticeDue { .. } => {
                self.one_more(&self.notices, metric_names::COMPONENT_NOTICES);
            }
            Moment::Slow(of) => self.is_behind(metric_names::READER_SLOW, &of, |it| &it.slow),
            Moment::PlaceLost(of) => {
                self.is_behind(metric_names::READER_PLACES_LOST, &of, |it| &it.places_lost);
            }
            // The records of a push come as `Sent`.
            Moment::Pushed { .. }
            | Moment::Resized { .. }
            | Moment::LoadBegan
            | Moment::Taken { .. }
            | Moment::StepBegan { .. } => {}
        }
    }

    fn wants_takes(&self) -> bool {
        false
    }

    fn wants_beginnings(&self) -> bool {
        false
    }
}
