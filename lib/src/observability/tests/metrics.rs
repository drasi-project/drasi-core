// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use drasi_contracts::{contract::Error, ComponentId, ComponentRole};
use drasi_graph_runner::{
    ChangeCounts, Failure, LoadOutcome, Moment, ReaderOf, Refusal, RunnerError, StepOutcome,
    Watched, Watcher as _,
};
use std::{
    collections::BTreeMap,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

use crate::test_fixtures::{
    metrics::{RecordingMetrics, Telling},
    named_component_id,
};

fn graph(metrics: &RecordingMetrics) -> GraphTelemetry {
    graph_with(Arc::new(metrics.clone()))
}

fn graph_with(recorder: Arc<dyn metrics::Recorder + Send + Sync>) -> GraphTelemetry {
    graph_of(TelemetrySettings::new(TelemetryProfile::Basic), recorder)
}

fn graph_of(
    settings: TelemetrySettings,
    recorder: Arc<dyn metrics::Recorder + Send + Sync>,
) -> GraphTelemetry {
    TelemetryOptions::new(settings.with_tracing(false))
        .with_instance_id("metrics-tests")
        .with_metric_context(
            MetricRegistrationContext::new(recorder, RegistrationLimits::default()).unwrap(),
        )
        .resolve("graph", None)
        .unwrap()
}

fn owner(metrics: &RecordingMetrics) -> Arc<ComponentObservations> {
    graph(metrics).observations(scoped("component", ComponentRole::Reaction), 1)
}

fn scoped(name: &str, role: ComponentRole) -> ScopedComponent {
    ScopedComponent::new(crate::test_fixtures::named_component_id(name), role)
}

#[tokio::test(start_paused = true)]
async fn worker_effect_success_precedes_checkpointing_and_stale_updates_are_fenced() {
    let metrics = RecordingMetrics::default();
    let owner = owner(&metrics);
    let worker = owner.scope(async { WorkerTelemetry::capture() }).await;
    let mut work = worker.reaction_batch_work();
    tokio::time::advance(Duration::from_secs(2)).await;
    work.finish(true);
    tokio::time::advance(Duration::from_secs(5)).await;
    drop(work);
    assert_eq!(
        metrics.histogram(
            "drasi.component.operation.duration",
            &[("operation", "reaction_batch"), ("outcome", "success")]
        ),
        vec![2.0]
    );
    let mut failed = worker.reaction_work();
    failed.finish(false);
    assert_eq!(
        metrics.count(
            "drasi.errors",
            &[("operation", "reaction"), ("error_kind", "processing")]
        ),
        1
    );
    assert_eq!(metrics.count("drasi.errors", &[]), 1);
    let mut stale = worker.reaction_work();
    owner.revoke();
    stale.finish(false);
    assert_eq!(metrics.count("drasi.errors", &[]), 1);
}

#[test]
fn exclusions_leave_no_detail_observer_or_recorder_registrations() {
    let metrics = RecordingMetrics::default();
    let graph = TelemetryOptions::new(
        TelemetrySettings::new(TelemetryProfile::Basic)
            .with_tracing(false)
            .exclude_metrics(""),
    )
    .with_instance_id("excluded")
    .with_metric_context(
        MetricRegistrationContext::new(Arc::new(metrics.clone()), RegistrationLimits::default())
            .unwrap(),
    )
    .resolve("graph", None)
    .unwrap();
    let _owner = graph.observations(scoped("query", ComponentRole::ContinuousModel), 1);
    assert!(metrics.is_empty());
}

/// What each series has counted, and its times in seconds. The name is a short one with the labels
/// that are not those of the component.
fn series(metrics: &RecordingMetrics) -> BTreeMap<String, (u64, Vec<f64>)> {
    let of_a_component = |label: &str| {
        label.starts_with("component_") || ["instance_id", "graph_id"].contains(&label)
    };
    let series = metrics.all().into_iter().map(|(name, labels, values)| {
        let labels = labels.iter().filter(|(label, _)| !of_a_component(label));
        let labels = labels.map(|(label, value)| format!(" {label}={value}"));
        let name = name.trim_start_matches("drasi.component.").to_owned();
        let name = name + &labels.collect::<String>();
        (name, (values.counter, values.histogram))
    });
    series.collect()
}

/// A line for each series that has counted more in `now` than in `before`.
fn growth(
    before: &BTreeMap<String, (u64, Vec<f64>)>,
    now: BTreeMap<String, (u64, Vec<f64>)>,
) -> Vec<String> {
    let lines = now.into_iter().filter_map(|(name, (count, times))| {
        let (had, had_times) = before.get(&name).cloned().unwrap_or_default();
        match (count - had, &times[had_times.len()..]) {
            (0, []) => None,
            (0, new) => Some(format!("{name} {new:?}")),
            (more, _) => Some(format!("{name} +{more}")),
        }
    });
    lines.collect()
}

/// Each moment comes twice, at the second of two ports. The lines beside it are all that counts,
/// and no series is registered twice.
#[test]
fn each_moment_counts_at_its_port_and_with_its_time() {
    let metrics = RecordingMetrics::default();
    let counters = FlowCounters::of(&graph(&metrics)).expect("the metrics are on");
    let big_orders = scoped("big-orders", ComponentRole::ContinuousModel);
    let component = big_orders.id.clone();
    counters.describes([big_orders]);
    let two = |ports: [&str; 2]| ports.map(Arc::<str>::from);
    let heard = counters.watches(&Watched {
        component: &component,
        in_ports: &two(["orders", "returns"]),
        out_ports: &two(["out", "more"]),
        notice_ports: &two(["due", "later"]),
    });
    let heard = heard.expect("the metrics are on");

    let processed = |notice, late, step| Moment::Processed {
        port: 1,
        notice,
        late,
        step,
        changes: 3,
    };
    let sent = Moment::Sent {
        port: 1,
        changes: ChangeCounts {
            inserts: 2,
            updates: 3,
            deletes: 4,
        },
    };
    let (took, commit) = (Duration::from_millis(400), Duration::from_millis(50));
    let step = |outcome, commit| Moment::StepEnded {
        port: 1,
        notice: false,
        outcome,
        took,
        commit,
        // It is no reaction, so nothing counts this.
        since_push: Some(took),
    };
    let loads = |commit| Moment::LoadWentOn {
        port: 1,
        changes: 5,
        commit,
    };
    let load = |outcome| Moment::LoadEnded { outcome, took };
    let refused = |reason| Moment::PushRefused {
        port: Some("more").filter(|_| reason != Refusal::NoSuchPort),
        reason,
    };
    let [orders, audit] = ["orders", "audit"].map(named_component_id);
    let of = |sender: &ComponentId| ReaderOf {
        port: 1,
        sender: sender.clone(),
        sender_port: "out".into(),
    };
    let behind = |what, sender| {
        format!("drasi.reader.{what} from_component_id={sender} from_port=out port=returns +1")
    };
    let (slow_for_orders, slow_for_audit) = (behind("slow", &orders), behind("slow", &audit));
    let lost_at_orders = behind("places_lost", &orders);

    let steady = "changes_processed phase=steady port=returns +3";
    let bootstrap = "changes_processed phase=bootstrap port=returns +5";
    let (input, late) = ("inputs_processed port=returns +1", "late_records +1");
    let (calls_step, calls_commit) = ("calls operation=step +1", "calls operation=commit +1");
    let calls_load = "calls operation=load +1";
    let table: [(Moment<'_>, &[&str]); 30] = [
        (processed(false, false, true), &[steady, input]),
        // B4: the component never saw the record.
        (processed(false, false, false), &[input]),
        (processed(false, true, true), &[steady, input, late]),
        // C10: a notice is no input, and it can be late.
        (processed(true, false, true), &[]),
        (processed(true, true, true), &[late]),
        (
            sent,
            &[
                "changes_emitted change_kind=add port=more +2",
                "changes_emitted change_kind=delete port=more +4",
                "changes_emitted change_kind=update port=more +3",
                "outputs_emitted port=more +1",
            ],
        ),
        (
            step(StepOutcome::Done, Some(commit)),
            &[
                calls_commit,
                calls_step,
                "operation.duration operation=commit outcome=success [0.05]",
                "operation.duration operation=step outcome=success [0.4]",
            ],
        ),
        (
            step(StepOutcome::Failed, Some(commit)),
            &[
                calls_commit,
                calls_step,
                "operation.duration operation=commit outcome=error [0.05]",
                "operation.duration operation=step outcome=error [0.4]",
            ],
        ),
        (
            step(StepOutcome::Undone, None),
            &[calls_step, "operation.duration operation=step outcome=cancelled [0.4]"],
        ),
        (Moment::LoadBegan, &[]),
        (loads(None), &[bootstrap]),
        (
            loads(Some(commit)),
            &[
                calls_commit,
                bootstrap,
                "operation.duration operation=commit outcome=success [0.05]",
            ],
        ),
        (
            load(LoadOutcome::Done),
            &[calls_load, "operation.duration operation=load outcome=success [0.4]"],
        ),
        (
            load(LoadOutcome::Failed),
            &[calls_load, "operation.duration operation=load outcome=error [0.4]"],
        ),
        (
            load(LoadOutcome::GivenUp),
            &[calls_load, "operation.duration operation=load outcome=cancelled [0.4]"],
        ),
        (
            refused(Refusal::SwitchedOff),
            &["pushes_refused port=more reason=switched_off +1"],
        ),
        (
            refused(Refusal::NotRunning),
            &["pushes_refused port=more reason=not_running +1"],
        ),
        (
            refused(Refusal::Transform),
            &["pushes_refused port=more reason=does_not_fit +1"],
        ),
        (
            refused(Refusal::Schema),
            &["pushes_refused port=more reason=does_not_fit +1"],
        ),
        (
            refused(Refusal::NoSuchPort),
            &["pushes_refused port=none reason=no_such_port +1"],
        ),
        (
            refused(Refusal::WrongPosition),
            &["pushes_refused port=more reason=wrong_position +1"],
        ),
        (
            refused(Refusal::NotStorable),
            &["pushes_refused port=more reason=not_storable +1"],
        ),
        (
            refused(Refusal::Store),
            &["pushes_refused port=more reason=store +1"],
        ),
        (Moment::BeganAgain, &["restarts +1"]),
        (Moment::NoticeDue { port: 1 }, &["notices +1"]),
        (Moment::Slow(of(&orders)), &[&slow_for_orders]),
        // The port reads from another component now.
        (Moment::Slow(of(&audit)), &[&slow_for_audit]),
        (Moment::PlaceLost(of(&orders)), &[&lost_at_orders]),
        (Moment::Resized { port: 1, size: 8 }, &[]),
        (
            Moment::Taken {
                port: 1,
                notice: false,
            },
            &[],
        ),
    ];
    let mut wrong = Vec::new();
    for (moment, expected) in table {
        for _ in 0..2 {
            let before = series(&metrics);
            heard.sees(moment.clone());
            let counted = growth(&before, series(&metrics));
            if counted != expected {
                wrong.push(format!("{moment:?} counted {counted:?}"));
            }
        }
    }
    let all = metrics.all().into_iter();
    let again = all.filter(|(.., values)| values.registrations != 1);
    let again: Vec<_> = again.map(|(name, labels, _)| (name, labels)).collect();
    assert!(wrong.is_empty() && again.is_empty(), "{wrong:#?} {again:?}");
}

/// The runner keeps the time of a push beside each record, and only when a reaction shows it.
#[test]
fn a_source_times_its_pushes_only_for_a_series_that_is_on() {
    for (excluded, expected) in [("end_to_end", false), ("operation.duration", true)] {
        let settings = TelemetrySettings::new(TelemetryProfile::Basic).exclude_metrics(excluded);
        let graph = graph_of(settings, Arc::new(RecordingMetrics::default()));
        let counters = FlowCounters::of(&graph).expect("the metrics are on");
        let orders = scoped("orders", ComponentRole::Source);
        let component = orders.id.clone();
        counters.describes([orders]);
        let heard = counters.watches(&Watched {
            component: &component,
            in_ports: &[],
            out_ports: &["out".into()],
            notice_ports: &[],
        });
        let wants = heard.map(|heard| heard.wants_push_times());
        assert_eq!(wants, Some(expected), "without {excluded}");
    }
}

/// The work of `orders` is its `run`, and that of `email` its steps. `email` can fail in its load
/// too.
#[test]
fn each_failure_of_the_work_has_its_operation_and_its_kind() {
    let metrics = RecordingMetrics::default();
    let counters = FlowCounters::of(&graph(&metrics)).expect("the metrics are on");
    let orders = scoped("orders", ComponentRole::Source);
    let email = scoped("email", ComponentRole::Reaction);
    let (source, reaction) = (orders.id.clone(), email.id.clone());
    counters.describes([orders, email]);
    for component in [&source, &reaction] {
        let heard = counters.watches(&Watched {
            component,
            in_ports: &[],
            out_ports: &[],
            notice_ports: &[],
        });
        assert!(heard.is_some());
    }
    let error = || Error::permanent("no");
    let failures = [
        (Failure::Run(error()), "processing", ["run", "run"]),
        (Failure::Index(error()), "storage", ["load", "load"]),
        (Failure::State(error()), "storage", ["run", "step"]),
        (
            Failure::Panicked(String::new()),
            "processing",
            ["run", "step"],
        ),
        (
            Failure::LostItsPlace(Vec::new()),
            "too_slow",
            ["step", "step"],
        ),
        (
            Failure::Runner(RunnerError::Closed),
            "other",
            ["run", "step"],
        ),
    ];
    for (failure, kind, [of_a_source, of_a_reaction]) in failures {
        let of_a_load = match failure {
            Failure::Run(_) => "run",
            _ => "load",
        };
        for (component, operation, loads) in [
            (&source, of_a_source, false),
            (&reaction, of_a_reaction, false),
            (&reaction, of_a_load, true),
        ] {
            let labels = [
                ("component_id", component.as_str()),
                ("operation", operation),
                ("error_kind", kind),
            ];
            let errors = || {
                let all = metrics.count("drasi.errors", &[]);
                (metrics.count("drasi.errors", &labels), all)
            };
            let (of_it, all) = errors();
            counters.failed(component, &failure, loads);
            assert_eq!(errors(), (of_it + 1, all + 1), "{failure} of {operation}");
        }
    }
    let before = metrics.count("drasi.errors", &[]);
    // That one was counted with the answer of the hook.
    counters.failed(&reaction, &Failure::SettingsPanicked(String::new()), false);
    counters.forgets(&source);
    counters.failed(&source, &Failure::Run(error()), false);
    assert_eq!(metrics.count("drasi.errors", &[]), before);
}

/// The recorder is code of the host. It asks on another thread, so that a lock that is held while it
/// is called is seen, and not waited for.
#[test]
fn the_recorder_hears_of_a_name_when_the_names_are_not_locked() {
    let (telemetry, answers) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
    let (asked, answered) = (telemetry.clone(), answers.clone());
    let recorder = Telling {
        metrics: RecordingMetrics::default(),
        hears: Arc::new(move |_| {
            let telemetry: Option<GraphTelemetry> = asked.lock().unwrap().clone();
            let Some(telemetry) = telemetry else { return };
            let (says, said) = mpsc::channel();
            std::thread::spawn(move || {
                telemetry.sync_component_names([]);
                says.send(())
            });
            let said = said.recv_timeout(Duration::from_secs(1));
            answered.lock().unwrap().push(said.is_ok());
        }),
    };
    let metrics = recorder.metrics.clone();
    let graph = graph_with(Arc::new(recorder));
    *telemetry.lock().unwrap() = Some(graph.clone());
    let orders = scoped("orders", ComponentRole::Source);
    for name in ["orders", "sales"] {
        graph.sync_component_names([(orders.clone(), name.to_owned())]);
    }
    *telemetry.lock().unwrap() = None;
    let answers = answers.lock().unwrap().clone();
    // For each name its series and its 1, and the 0 and the end of the first one.
    assert_eq!(answers, [true; 6]);
    for (name, value) in [("orders", 0.0), ("sales", 1.0)] {
        let values = metrics.matching("drasi.component.info", &[("component_name", name)]);
        assert_eq!(values[0].gauge, value, "{name}");
    }
}

/// The same while it hears of the object of a component: that it is up or not, and of its hooks.
#[test]
fn the_recorder_hears_of_a_component_when_its_object_is_not_locked() {
    type Asked = Arc<Mutex<Option<Arc<ComponentObservations>>>>;
    let (object, answers) = (Asked::default(), Arc::new(Mutex::new(Vec::new())));
    let (asked, answered) = (object.clone(), answers.clone());
    let recorder = Telling {
        metrics: RecordingMetrics::default(),
        hears: Arc::new(move |_| {
            let Some(object) = asked.lock().unwrap().clone() else {
                return;
            };
            let (says, said) = mpsc::channel();
            std::thread::spawn(move || {
                // It is the active one already, so nothing changes. But it needs every lock.
                object.comes_forward();
                says.send(())
            });
            let said = said.recv_timeout(Duration::from_secs(1));
            answered.lock().unwrap().push(said.is_ok());
        }),
    };
    let metrics = recorder.metrics.clone();
    let email = scoped("email", ComponentRole::Reaction);
    let owner = graph_with(Arc::new(recorder)).observations(email, 1);
    *object.lock().unwrap() = Some(owner.clone());
    owner.update_up(true);
    let parent = ExecutionContext::default();
    drop(owner.begin(ObservedOperation::Start, &parent, Default::default()));
    owner.revoke();
    *object.lock().unwrap() = None;
    // That it is up, one call, its time, and that it is not up any more.
    assert_eq!(*answers.lock().unwrap(), [true; 4]);
    let up = metrics.matching("drasi.component.up", &[]);
    assert_eq!(up[0].gauge_samples, [0.0, 1.0, 0.0]);
}

/// A task that a component left behind can keep the runner, and with it the counters.
#[test]
fn the_counters_of_the_data_keep_nothing_of_the_graph() {
    let metrics = RecordingMetrics::default();
    let telemetry = graph(&metrics);
    let orders = scoped("orders", ComponentRole::Source);
    telemetry.sync_component_names([(orders.clone(), "orders".to_owned())]);
    telemetry.observations(orders, 1).update_up(true);
    let value = |series| metrics.matching(series, &[])[0].gauge;
    let of_the_graph = ["drasi.component.info", "drasi.component.up"];
    assert_eq!(of_the_graph.map(value), [1.0, 1.0]);
    let counters = FlowCounters::of(&telemetry);
    drop(telemetry);
    assert_eq!(of_the_graph.map(value), [0.0, 0.0]);
    drop(counters);
}
