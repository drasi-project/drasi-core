// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the metrics say of the data of a graph: the records, the changes, the steps, the loads,
//! the refused pushes and the failures of each component. Its spans are in [`spans`].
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
//! Each step that a reaction ends also says how long ago the graph took the push that caused it.
//! The runner keeps that time beside each record, when who hears of the source wants it. `email`
//! and `audit` each have their own series of it.
//!
//! The runner asks who hears of a component when it gets the component, and the answer has a
//! handle for each of its ports ([`ComponentCounters`]). After that a record costs its adds: no
//! lookup, no lock and no allocation. What most components never have is registered when it
//! first counts.
//!
//! A counter belongs to the component and not to its object. It goes on when the component gets
//! a new object, and when it begins again and its own numbers begin at 0 (B7).
//!
//! What goes up and down is not counted. A task reads it once a second ([`GaugeTask`]): what each
//! component does, how full each buffer is, and how far each reader is behind.

mod spans;

use std::{
    collections::{btree_map::Entry, BTreeMap},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
    time::Duration,
};

use drasi_contracts::{
    contract::Activity,
    sync::MutexExt as _,
    telemetry::{metric_names, ScopedComponent, TelemetryScope},
    ComponentId, ComponentRole,
};
use drasi_graph_runner::{
    Begins, ComponentGauges, ComponentWatcher, Failure, Follower, LoadOutcome, Moment, ReaderOf,
    Refusal, Runner, SettingsAnswer, StepOutcome, Watched, Watcher,
};
use metrics::{Counter, Gauge, Histogram};
use tokio::{
    sync::watch,
    task::{coop::consume_budget, AbortHandle},
    time::{interval, MissedTickBehavior},
};

use super::{operations::ObservedOperation, GraphTelemetry};
use spans::Spans;

/// The counters of the data of one graph, and who opens its spans. Each of the two works without
/// the other.
pub(crate) struct FlowCounters {
    telemetry: GraphTelemetry,
    counts: bool,
    opens_spans: bool,
    /// The role and the kind of each component of the graph, which the runner does not know.
    described: Mutex<BTreeMap<ComponentId, ScopedComponent>>,
    /// The counters of each component that the runner has.
    counters: Mutex<BTreeMap<ComponentId, Arc<ComponentCounters>>>,
    has_ended: Arc<AtomicBool>,
}

impl FlowCounters {
    /// None when the graph collects no metrics and no spans: then the runner has no watcher.
    pub(crate) fn of(telemetry: &GraphTelemetry) -> Option<Arc<Self>> {
        let policy = telemetry.policy();
        let counts = policy.metrics_enabled() && telemetry.metric_context().is_some();
        let opens_spans = policy.tracing_enabled() && telemetry.directives_take_spans();
        (counts || opens_spans).then(|| {
            Arc::new(Self {
                counts,
                opens_spans,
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

    /// The component was to take new settings while it worked, and the hook took this long.
    pub(crate) fn reconfigured(
        &self,
        component: &ComponentId,
        answer: &SettingsAnswer,
        took: Duration,
    ) {
        if let Some(counters) = self.of_component(component) {
            counters.reconfigured(answer, took);
        }
    }

    /// The component was to take new settings that have no value, so no hook was called.
    pub(crate) fn settings_have_no_value(&self, component: &ComponentId) {
        if let Some(counters) = self.of_component(component) {
            counters.reconfigure().calls.increment(1);
            counters.could_not_reconfigure();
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

    /// Starts the task that reads the gauges of every component, now and then once a second. It
    /// holds the runner weakly.
    pub(crate) fn shows_gauges(self: &Arc<Self>, runner: &Arc<Runner>) -> GaugeTask {
        let (counters, runner) = (self.clone(), Arc::downgrade(runner));
        let (lives, ended) = watch::channel(());
        let task = tokio::spawn(async move {
            let _lives = lives;
            if !counters.counts {
                return;
            }
            let mut gauges = Gauges::default();
            let mut second = interval(Duration::from_secs(1));
            second.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                second.tick().await;
                if gauges.reads(&counters, &runner).await.is_none() {
                    return;
                }
            }
        });
        GaugeTask {
            task: task.abort_handle(),
            ended,
        }
    }
}

/// The task that shows the gauges of a graph. It ends with this.
///
/// It sets a gauge when its value has changed, and every gauge again once a minute: an exporter can
/// drop a series that nobody sets for a while, and a recorder that has panicked can have missed a
/// value.
pub(crate) struct GaugeTask {
    task: AbortHandle,
    /// Its sender goes with the task, after the gauges.
    ended: watch::Receiver<()>,
}

impl GaugeTask {
    /// Ends the task. When this returns, every gauge has 0 and none is set again. It can be called
    /// again, also after a call that was cancelled.
    pub(crate) async fn ends(&self) {
        self.task.abort();
        // Nothing is ever sent, so this waits until the sender is gone.
        let _ = self.ended.clone().changed().await;
    }
}

impl Drop for GaugeTask {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Every gauge of a graph. A round reads all components. What it did not find is not there any
/// more, and has 0 from then on. So has everything when this goes.
#[derive(Default)]
struct Gauges {
    round: u64,
    of: BTreeMap<ComponentId, OfOne>,
}

/// The gauges of one component.
struct OfOne {
    series: Arc<Series>,
    shown: BTreeMap<What, Shown>,
}

/// What a gauge of a component says.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum What {
    /// Whether the component does this.
    Does(&'static str),
    /// The records in the buffer of this OUT port.
    Holds(Arc<str>),
    /// The most records that the buffer of this OUT port holds.
    Size(Arc<str>),
    /// How far the component is behind at this input.
    Behind {
        port: Arc<str>,
        sender: ComponentId,
        sender_port: Arc<str>,
    },
}

struct Shown {
    gauge: Gauge,
    value: usize,
    /// The last round that found it.
    round: u64,
}

impl Drop for Shown {
    fn drop(&mut self) {
        if self.value != 0 {
            self.gauge.set(0.0);
        }
    }
}

impl Gauges {
    /// One round. None: the runner is gone.
    async fn reads(&mut self, counters: &FlowCounters, runner: &Weak<Runner>) -> Option<()> {
        let components = counters.counters.lock_recover().clone();
        self.begins_a_round(&components);
        for component in components.keys() {
            // The runner is locked for one component at a time. One that it does not have has
            // nothing to show.
            let now = runner.upgrade()?.gauges_of(component);
            if let Ok(now) = now {
                self.shows(component, now);
            }
            // A large graph leaves room for the other tasks of its thread.
            consume_budget().await;
        }
        self.ends_the_round();
        Some(())
    }

    /// The graph has these components now.
    fn begins_a_round(&mut self, components: &BTreeMap<ComponentId, Arc<ComponentCounters>>) {
        self.round += 1;
        self.of.retain(|id, of| {
            let now = components.get(id);
            now.is_some_and(|now| now.series.are_those_of(&of.series))
        });
        for (id, counters) in components {
            self.of.entry(id.clone()).or_insert_with(|| OfOne {
                series: counters.series.clone(),
                shown: BTreeMap::new(),
            });
        }
    }

    /// The numbers of this component. How far a reader is behind is a gauge of the reader.
    fn shows(&mut self, component: &ComponentId, now: ComponentGauges) {
        let round = self.round;
        if let Some(of) = self.of.get_mut(component) {
            for activity in ACTIVITIES {
                let does = What::Does(word_of(activity));
                of.shows(does, usize::from(activity == now.activity), round);
            }
            for buffer in &now.outputs {
                of.shows(What::Holds(buffer.port.clone()), buffer.held, round);
                of.shows(What::Size(buffer.port.clone()), buffer.size, round);
            }
        }
        for buffer in now.outputs {
            for reader in buffer.readers {
                // One that came in this round is there in the next one.
                if let Some(of) = self.of.get_mut(&reader.reader) {
                    let input = What::Behind {
                        port: reader.in_port,
                        sender: component.clone(),
                        sender_port: buffer.port.clone(),
                    };
                    of.shows(input, reader.behind, round);
                }
            }
        }
    }

    fn ends_the_round(&mut self) {
        for of in self.of.values_mut() {
            of.shown.retain(|_, shown| shown.round == self.round);
        }
    }
}

impl OfOne {
    /// Sets the gauge when it is new or has another value, and in each 60th round.
    fn shows(&mut self, what: What, value: usize, round: u64) {
        match self.shown.entry(what) {
            Entry::Occupied(mut shown) => {
                let shown = shown.get_mut();
                shown.round = round;
                if shown.value != value || round.is_multiple_of(60) {
                    shown.value = value;
                    shown.gauge.set(value as f64);
                }
            }
            Entry::Vacant(new) => {
                let gauge = new.key().gauge(&self.series);
                gauge.set(value as f64);
                new.insert(Shown {
                    gauge,
                    value,
                    round,
                });
            }
        }
    }
}

impl What {
    fn gauge(&self, series: &Series) -> Gauge {
        match self {
            Self::Does(activity) => {
                series.gauge(metric_names::COMPONENT_ACTIVITY, &[("activity", activity)])
            }
            Self::Holds(port) => series.gauge(metric_names::BUFFER_RECORDS, &[("port", port)]),
            Self::Size(port) => series.gauge(metric_names::BUFFER_SIZE, &[("port", port)]),
            Self::Behind {
                port,
                sender,
                sender_port,
            } => {
                let labels = of_an_input(port, sender, sender_port);
                series.gauge(metric_names::READER_BEHIND, &labels)
            }
        }
    }
}

const ACTIVITIES: [Activity; 5] = [
    Activity::Processing,
    Activity::Loading,
    Activity::WaitingForSender,
    Activity::Stopped,
    Activity::Failed,
];

fn word_of(activity: Activity) -> &'static str {
    match activity {
        Activity::Processing => "processing",
        Activity::Loading => "loading",
        Activity::WaitingForSender => "waiting_for_sender",
        Activity::Stopped => "stopped",
        Activity::Failed => "failed",
    }
}

/// The labels of a series of one input of a component.
fn of_an_input<'a>(
    port: &'a str,
    sender: &'a ComponentId,
    sender_port: &'a str,
) -> [(&'static str, &'a str); 3] {
    [
        ("port", port),
        ("from_component_id", sender.as_str()),
        ("from_port", sender_port),
    ]
}

impl Watcher for FlowCounters {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let component = self.described.lock_recover().get(of.component).cloned()?;
        let telemetry = self.telemetry.component(component);
        let spans = self.opens_spans.then(|| Spans::of(&telemetry, of));
        let counters = Arc::new(ComponentCounters {
            counts: self.counts,
            spans: spans.flatten(),
            ..ComponentCounters::new(Series(telemetry), of, self.has_ended.clone())
        });
        let id = of.component.clone();
        let before = self.counters.lock_recover().insert(id, counters.clone());
        drop(before);
        Some(counters)
    }
}

/// Registers the series of one component.
struct Series(GraphTelemetry);

impl Series {
    /// The component is the same one, of the same kind.
    fn are_those_of(self: &Arc<Self>, other: &Arc<Self>) -> bool {
        Arc::ptr_eq(self, other) || self.0.scope() == other.0.scope()
    }

    fn role(&self) -> Option<ComponentRole> {
        self.0.scope().and_then(TelemetryScope::role)
    }

    fn has_steps(&self) -> bool {
        matches!(
            self.role(),
            Some(ComponentRole::ContinuousModel | ComponentRole::Reaction)
        )
    }

    fn end_to_end(&self) -> Option<Histogram> {
        let name = metric_names::PIPELINE_END_TO_END_DURATION;
        let is_reaction = self.role() == Some(ComponentRole::Reaction);
        is_reaction.then(|| self.histogram(name, &[]))
    }

    fn counter(&self, name: &str, labels: &[(&str, &str)]) -> Counter {
        let registered = self.0.register(name, owned(labels)).counter();
        // The catalogue says that it is one.
        registered.unwrap_or_else(|_| Counter::noop())
    }

    fn gauge(&self, name: &str, labels: &[(&str, &str)]) -> Gauge {
        let registered = self.0.register(name, owned(labels)).gauge();
        registered.unwrap_or_else(|_| Gauge::noop())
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
        let outcomes = [Outcome::Success, Outcome::Error, Outcome::Cancelled];
        Calls {
            calls: self.counter(metric_names::COMPONENT_CALLS, &[of_the_operation]),
            durations: outcomes.map(Outcome::label).map(duration),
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

impl Outcome {
    /// As the series and the spans have it.
    fn label(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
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
    series: Arc<Series>,
    /// The graph collects metrics.
    counts: bool,
    /// None when the graph opens no spans.
    spans: Option<Arc<Spans>>,
    has_ended: Arc<AtomicBool>,
    inputs: Vec<Input>,
    outputs: Vec<Output>,
    /// None for a component that has no steps.
    step: Option<Calls>,
    /// From the push of a source to the end of the step. None for what is no reaction.
    end_to_end: Option<Histogram>,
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
            end_to_end: series.end_to_end(),
            load: Rarely::new(),
            commit: Rarely::new(),
            reconfigure: Rarely::new(),
            late: Rarely::new(),
            restarts: Rarely::new(),
            notices: Rarely::new(),
            refused: std::array::from_fn(|_| Rarely::new()),
            series: Arc::new(series),
            counts: true,
            spans: None,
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
            // It was counted with the answer of the hook.
            Failure::SettingsPanicked(_) => return,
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

    fn reconfigure(&self) -> &Calls {
        let calls = || self.series.calls(ObservedOperation::Reconfigure.label());
        self.reconfigure.get(calls)
    }

    fn could_not_reconfigure(&self) {
        let operation = ObservedOperation::Reconfigure;
        self.one_error(operation.label(), operation.error_kind());
    }

    fn reconfigured(&self, answer: &SettingsAnswer, took: Duration) {
        let outcome = match answer {
            SettingsAnswer::Taken => Outcome::Success,
            SettingsAnswer::Refused(_) | SettingsAnswer::Panicked => Outcome::Error,
            SettingsAnswer::WorkEnded => Outcome::Cancelled,
        };
        self.reconfigure().ended(outcome, took);
        if matches!(outcome, Outcome::Error) {
            self.could_not_reconfigure();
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
            let labels = of_an_input(&input.name, &of.sender, &of.sender_port);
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
        if !self.counts || self.has_ended.load(Ordering::Acquire) {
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
                since_push,
                ..
            } => {
                if let Some(step) = &self.step {
                    step.ended(outcome.into(), took);
                }
                if let (Some(end_to_end), Some(since)) = (&self.end_to_end, since_push) {
                    end_to_end.record(since.as_secs_f64());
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
            Moment::Resized { .. }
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

    fn wants_push_times(&self) -> bool {
        let policy = self.series.0.policy();
        policy.allows_metric(metric_names::PIPELINE_END_TO_END_DURATION)
    }

    fn wants_to_follow(&self) -> bool {
        self.spans.is_some()
    }

    fn follows(&self, work: Begins<'_>) -> Option<Box<dyn Follower>> {
        let spans = self.spans.as_ref()?;
        let has_ended = self.has_ended.load(Ordering::Acquire);
        (!has_ended).then(|| spans.follows(work))?
    }
}
