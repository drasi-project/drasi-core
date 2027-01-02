// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the watcher hears of the data: each moment once, with the increase of the number that
//! it is about, and never under the lock of the graph.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

use drasi_contracts::{contract::prelude::*, definition::TransformEntry, sync::MutexExt};
use drasi_graph_runner::{
    ChangeCounts, Command, ComponentPlan, ComponentWatcher, Failure, GraphMoment, Input, Moment,
    Options, ReaderOf, Runner, RunnerError, Start, StepOutcome, Watched, Watcher,
};
use drasi_scripted_components::{
    Hook, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;
use tokio::time::sleep;

use crate::{
    begins_from_store::{with_outputs, with_sizes, with_two_outputs},
    fit::{typed, wrong, Typed},
    host::{id, order, orders, quiet, Host, BEGIN},
    index::{index_store, Counted, Store},
    logged::Logged,
    store::{Fragile, WRITE},
};

const NAMES: [&str; 7] = [
    "orders",
    "big-orders",
    "email",
    "audit",
    "left",
    "right",
    "joined",
];

fn name(component: &ComponentId) -> &'static str {
    let mut names = NAMES.into_iter();
    names.find(|name| id(name) == *component).expect("a name")
}

/// Keeps every moment, with the id of its component and the names of its ports: those that the
/// runner gave when it asked about the component.
#[derive(Default)]
pub struct Seen {
    heard: Arc<Mutex<Vec<Heard>>>,
    /// What it was asked about, in short.
    asked: Mutex<Vec<(ComponentId, String)>>,
}

/// A moment as it was heard.
#[derive(Debug, Clone)]
struct Heard {
    /// None for a moment of the graph.
    component: Option<ComponentId>,
    /// Without the component, the record and the times.
    short: String,
    is: Is,
}

/// What a test looks at beside the text.
#[derive(Debug, Clone)]
enum Is {
    Stored(usize),
    Pushed(ChangeCounts),
    Sent(ChangeCounts),
    Began(RecordId),
    Processed { notice: bool, late: bool },
    Ended(Ended),
    LoadEnded(Duration),
    BeganAgain,
    Another,
}

#[derive(Debug, Clone)]
struct Ended {
    record: RecordId,
    outcome: StepOutcome,
    took: Duration,
    commit: Option<Duration>,
    since_push: Option<Duration>,
}

/// Hears of one component.
struct Of {
    heard: Arc<Mutex<Vec<Heard>>>,
    component: ComponentId,
    ins: Vec<Arc<str>>,
    outs: Vec<Arc<str>>,
    notices: Vec<Arc<str>>,
    /// The record of the step that began last.
    record: Mutex<Option<RecordId>>,
}

impl Watcher for Seen {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let (ins, outs) = (of.in_ports, of.out_ports);
        let notices = of.notice_ports;
        let asked = format!("{ins:?} {outs:?} {notices:?}").replace('"', "");
        let asked = (of.component.clone(), asked);
        self.asked.lock_recover().push(asked);
        Some(Arc::new(Of {
            heard: self.heard.clone(),
            component: of.component.clone(),
            ins: ins.to_vec(),
            outs: outs.to_vec(),
            notices: notices.to_vec(),
            record: Mutex::default(),
        }))
    }

    fn sees(&self, moment: GraphMoment) {
        let GraphMoment::Stored { not_stored, .. } = moment;
        self.heard.lock_recover().push(Heard {
            component: None,
            short: format!("stored, and {not_stored} are not"),
            is: Is::Stored(not_stored),
        });
    }
}

impl ComponentWatcher for Of {
    fn sees(&self, moment: Moment<'_>) {
        let heard = Heard {
            component: Some(self.component.clone()),
            short: self.short(&moment),
            is: self.is(&moment),
        };
        self.heard.lock_recover().push(heard);
    }
}

impl Of {
    fn is(&self, moment: &Moment<'_>) -> Is {
        match *moment {
            Moment::Pushed { changes, .. } => Is::Pushed(changes),
            Moment::Sent { changes, .. } => Is::Sent(changes),
            Moment::StepBegan { record, .. } => {
                *self.record.lock_recover() = Some(record.clone());
                Is::Began(record.clone())
            }
            Moment::Processed { notice, late, .. } => Is::Processed { notice, late },
            Moment::StepEnded {
                outcome,
                took,
                commit,
                since_push,
                ..
            } => Is::Ended(Ended {
                record: self.record.lock_recover().take().expect("a step"),
                outcome,
                took,
                commit,
                since_push,
            }),
            Moment::LoadEnded { took, .. } => Is::LoadEnded(took),
            Moment::BeganAgain => Is::BeganAgain,
            _ => Is::Another,
        }
    }

    fn of_a_record(&self, port: usize, notice: bool) -> &str {
        match notice {
            true => &self.notices[port],
            false => &self.ins[port],
        }
    }

    fn input(&self, of: &ReaderOf) -> String {
        let port = &self.ins[of.port];
        format!("{port} of {} {}", name(&of.sender), of.sender_port)
    }

    /// A moment in short, without its component, its record and its times.
    fn short(&self, moment: &Moment<'_>) -> String {
        let mark = |is: bool, mark: &'static str| if is { mark } else { "" };
        match *moment {
            Moment::Pushed {
                port,
                records,
                changes,
            } => {
                let port = port.map(|port| &*self.outs[port]);
                format!("pushed {records} with {} at {port:?}", changes.all())
            }
            Moment::PushRefused { port, reason } => format!("refused {reason:?} at {port:?}"),
            Moment::Sent { port, changes } => {
                format!("sent {} at {}", changes.all(), self.outs[port])
            }
            Moment::Taken { port, notice } => {
                let port = self.of_a_record(port, notice);
                format!("took {port}{}", mark(notice, " notice"))
            }
            Moment::StepBegan {
                port,
                notice,
                late,
                changes,
                ..
            } => {
                let port = self.of_a_record(port, notice);
                let marks = [mark(notice, " notice"), mark(late, " late")].concat();
                format!("began {changes} of {port}{marks}")
            }
            Moment::Processed {
                port,
                notice,
                late,
                step,
                changes,
            } => {
                let port = self.of_a_record(port, notice);
                let marks = [
                    mark(notice, " notice"),
                    mark(late, " late"),
                    mark(!step, " without a step"),
                ];
                format!("processed {changes} of {port}{}", marks.concat())
            }
            Moment::StepEnded {
                port,
                notice,
                outcome,
                ..
            } => format!("ended {} {outcome:?}", self.of_a_record(port, notice)),
            Moment::NoticeDue { port } => format!("notice at {}", self.notices[port]),
            Moment::Slow(ref of) => format!("slow {}", self.input(of)),
            Moment::PlaceLost(ref of) => format!("lost {}", self.input(of)),
            Moment::Resized { port, size } => format!("resized {} to {size}", self.outs[port]),
            Moment::LoadBegan => "load".to_owned(),
            Moment::LoadWentOn { port, changes, .. } => {
                format!("loaded {changes} of {}", self.ins[port])
            }
            Moment::LoadEnded { outcome, .. } => format!("load {outcome:?}"),
            Moment::BeganAgain => "began again".to_owned(),
        }
    }
}

impl Heard {
    fn is_of(&self, name: &str) -> bool {
        self.component.as_ref() == Some(&id(name))
    }
}

impl Seen {
    fn all(&self) -> Vec<Heard> {
        self.heard.lock_recover().clone()
    }

    /// What was told of this component, and is not told by this again. Nothing else is
    /// forgotten.
    pub fn of(&self, name: &str) -> Vec<String> {
        let mut told = Vec::new();
        self.heard.lock_recover().retain(|heard| {
            if heard.is_of(name) {
                told.push(heard.short.clone());
            }
            !heard.is_of(name)
        });
        told
    }

    /// The IN ports, the OUT ports and the ports for notices of each question about this
    /// component. It is not told by this again.
    fn asked(&self, name: &str) -> Vec<String> {
        let mut asked = Vec::new();
        self.asked.lock_recover().retain(|(component, ports)| {
            let is_its = *component == id(name);
            if is_its {
                asked.push(ports.clone());
            }
            !is_its
        });
        asked
    }

    /// How many steps the store lacked after each of its writes.
    pub fn writes(&self) -> Vec<usize> {
        let writes = self.all().into_iter().filter_map(|heard| match heard.is {
            Is::Stored(not_stored) => Some(not_stored),
            _ => None,
        });
        writes.collect()
    }

    /// Those of this kind, by the first word.
    fn only(&self, name: &str, kind: &str) -> Vec<String> {
        let mut told = self.of(name);
        told.retain(|told| told.starts_with(kind));
        told
    }

    /// How each step of the component ended.
    fn ends(&self, name: &str) -> impl Iterator<Item = Ended> {
        let of = self.all().into_iter().filter(|heard| heard.is_of(name));
        let ended = of.filter_map(|heard| match heard.is {
            Is::Ended(step) => Some(step),
            _ => None,
        });
        ended.collect::<Vec<_>>().into_iter()
    }

    /// The outcome, the time and the commit of each step of the component.
    fn steps(&self, name: &str) -> Vec<(StepOutcome, Duration, Option<Duration>)> {
        let steps = self.ends(name);
        steps
            .map(|step| (step.outcome, step.took, step.commit))
            .collect()
    }

    /// How long ago the push was, at the end of each step of the component.
    fn since_pushes(&self, name: &str) -> Vec<Option<Duration>> {
        self.ends(name).map(|step| step.since_push).collect()
    }
}

fn hears(watcher: Arc<dyn Watcher>) -> Host {
    Host::with(Options {
        graph_time: Some(BEGIN),
        watcher: Some(watcher),
        ..Options::default()
    })
}

fn watched() -> (Host, Arc<Seen>) {
    let seen = Arc::<Seen>::default();
    (hears(seen.clone()), seen)
}

/// `orders` and its reader `email`.
async fn one_reader(buffer: usize) -> (Host, Arc<Seen>) {
    let (mut host, seen) = watched();
    host.source("orders", buffer).await;
    host.reaction("email", "orders").await;
    (host, seen)
}

/// The three components of a line.
async fn line(host: &mut Host) {
    host.source("orders", 1000).await;
    host.model("big-orders", "orders", 1000).await;
    host.reaction("email", "big-orders").await;
}

// ---- Who hears of a component

/// `big-orders` gets a new object with these OUT ports, and works on.
async fn gets_ports(host: &mut Host, outputs: &[&str]) {
    let settings = json!({ "outputs": outputs });
    let input = Input {
        reader: id("big-orders"),
        in_port: "in".to_owned(),
        sender: id("orders"),
        out_port: "out".to_owned(),
    };
    let same = |_: &mut ComponentPlan| {};
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &[input], same);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    host.stop("big-orders").await;
    let exchanged = host.exchanges("big-orders", &prepared, object.expect("an object"));
    exchanged.expect("exchanged");
    host.start("big-orders").await;
}

/// `small` comes before `out`, so `out` has another number than before.
#[tokio::test(start_paused = true)]
async fn a_component_with_other_ports_is_asked_about_again() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    assert_eq!(seen.asked("big-orders"), ["[in] [out] []"]);
    gets_ports(&mut host, &["small", "out"]).await;
    assert_eq!(seen.asked("big-orders"), ["[in] [small, out] []"]);
    // `email` reads `out`, and has the ports that it had.
    assert_eq!(seen.asked("email"), ["[in] [] []"]);
    seen.of("big-orders");
    seen.of("email");

    let two = |_: &Record| orders(["s1", "s2"]);
    host.script("big-orders").sends("small", two);
    host.push("1").await.expect("a push");
    quiet().await;
    let expected = [
        "took in",
        "began 1 of in",
        "processed 1 of in",
        "sent 2 at small",
        "sent 1 at out",
        "ended in Done",
    ];
    assert_eq!(seen.of("big-orders"), expected);
    let expected = [expected[0], expected[1], expected[2], expected[5]];
    assert_eq!(seen.of("email"), expected);
}

/// The query reads the inputs of its definition, and names none itself. So the runner knows
/// such a port when it is connected.
#[tokio::test(start_paused = true)]
async fn an_in_port_that_only_the_definition_names_is_asked_about_when_it_comes() {
    let (mut host, seen) = watched();
    for sender in ["left", "right", "orders"] {
        host.source(sender, 10).await;
    }
    host.add_with::<ScriptedReaction>("joined", 1, json!({}), |plan| {
        plan.ports = Ports::default();
        plan.ports.inputs();
        plan.ports.input("r");
        plan.start = Start::Empty;
    });
    assert_eq!(seen.asked("joined"), ["[r] [] []"]);
    host.connect_to("joined", "r", "right");
    assert!(seen.asked("joined").is_empty());
    host.connect_to("joined", "l", "left");
    assert_eq!(seen.asked("joined"), ["[r, l] [] []"]);
    host.connect_to("joined", "o", "orders");
    assert_eq!(seen.asked("joined"), ["[r, l, o] [] []"]);
    // Another plan disconnects them and connects them again.
    let mut plan = host.plan_of("joined").clone();
    plan.start = Start::FromInputs;
    host.runner.replan(plan).expect("another plan");
    assert_eq!(seen.asked("joined"), ["[r, l, o] [] []"]);
    host.begins("joined").await;
    seen.of("joined");
    for (sender, port) in [("left", "l"), ("orders", "o"), ("right", "r")] {
        host.push_at(sender, "1", 1).await;
        quiet().await;
        let took = seen.of("joined");
        assert_eq!(took[0], format!("took {port}"));
        assert_eq!(took[2], format!("processed 1 of {port}"));
    }
}

/// The plan of `big-orders` comes later than the process. The log has `more` before `out`, and
/// so has the flow when the component goes on.
#[tokio::test(start_paused = true)]
async fn a_component_that_had_no_plan_is_asked_about_when_it_has_one() {
    let names = ["orders", "big-orders", "email"];
    let begin = || Options {
        graph_time: Some(BEGIN),
        ..Options::default()
    };
    // The component goes on with the ports that it had, or begins again with others.
    for (outputs, known, beginnings) in [
        (["out", "more"], "[in] [more, out] []", 0),
        (["small", "out"], "[in] [small, out] []", 1),
    ] {
        let mut graph = Logged::line(1).await;
        with_outputs(&mut graph, &["out", "more"]);
        graph.ends().await;
        let begun = graph.tries_next(1, begin()).await;
        begun.expect("the graph begins");
        graph.all_go_on(&names).await;
        graph.host.stop("email").await;
        graph.is_stored().await;

        graph.ends().await;
        graph.host.without_a_plan.insert(id("big-orders"));
        let seen = Arc::<Seen>::default();
        let options = Options {
            watcher: Some(seen.clone()),
            ..begin()
        };
        let begun = graph.tries_next(1, options).await;
        begun.expect("the graph begins");
        graph.host.without_a_plan.clear();
        // It is asked about each component of the whole graph.
        assert_eq!(seen.asked("orders"), ["[] [out] []"]);
        assert_eq!(seen.asked("big-orders"), ["[in] [more, out] []"]);
        assert_eq!(seen.asked("email"), ["[in] [] []"]);

        with_outputs(&mut graph, &outputs);
        graph.plan_comes("big-orders").await.expect("its plan");
        assert_eq!(seen.asked("big-orders"), [known]);
        graph.all_go_on(&names).await;
        let two = |_: &Record| orders(["s1", "s2"]);
        let other = outputs.into_iter().find(|port| *port != "out");
        let other = other.expect("another port");
        graph.host.script("big-orders").sends(other, two);
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let mut told = seen.of("big-orders");
        let again = told.iter().filter(|it| *it == "began again").count();
        assert_eq!(again, beginnings);
        assert_eq!(seen.only("email", "began again").len(), beginnings);
        told.retain(|it| it.starts_with("sent"));
        told.sort();
        let expected = ["sent 1 at out".to_owned(), format!("sent 2 at {other}")];
        assert_eq!(told, expected);
    }
}

/// Nothing is kept of `big-orders` and of `email`. A plan with the same sizes leaves the ports in
/// the order of the log. With another size the component goes and comes back, with the ports in the
/// order of its plan.
#[tokio::test(start_paused = true)]
async fn a_component_with_another_plan_is_asked_about_in_the_order_of_its_ports() {
    for (sizes, known) in [
        ([100, 100], "[in] [more, out] []"),
        ([100, 7], "[in] [out, more] []"),
    ] {
        let mut graph = with_two_outputs(1, [100, 100]).await;
        for name in ["email", "big-orders"] {
            graph.leaves_the_graph(name).await;
        }
        graph.ends().await;
        graph.host.without_a_plan.insert(id("big-orders"));
        let seen = Arc::<Seen>::default();
        let options = Options {
            graph_time: Some(BEGIN),
            watcher: Some(seen.clone()),
            ..Options::default()
        };
        let begun = graph.tries_next(1, options).await;
        begun.expect("the graph begins");
        graph.host.without_a_plan.clear();
        graph.plan_comes("big-orders").await.expect("its plan");
        seen.asked("big-orders");

        let plan = graph.host.plan_of("big-orders");
        with_sizes(plan, sizes);
        let plan = plan.clone();
        graph.host.runner.replan(plan).expect("another plan");
        graph.is_stored().await;
        assert_eq!(seen.asked("big-orders"), [known]);
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        let two = |_: &Record| orders(["s1", "s2"]);
        graph.host.script("big-orders").sends("more", two);
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        let mut sent = seen.only("big-orders", "sent");
        sent.sort();
        assert_eq!(sent, ["sent 1 at out", "sent 2 at more"]);
    }
}

// ---- A push

#[tokio::test(start_paused = true)]
async fn c6_a_push_tells_its_records_and_its_changes_by_kind() {
    let (host, seen) = one_reader(10).await;
    let changes = vec![
        order("1", 1),
        order("2", 1),
        Change::update(Node::new("Order", "1").set("total", 2)),
        Change::delete("2"),
    ];
    let pushed = host.script("orders").push("out", changes).await;
    pushed.expect("a push");
    // No changes send nothing, and the graph takes the push.
    let pushed = host.script("orders").push("out", Changes::new()).await;
    pushed.expect("a push");
    let told: Vec<_> = seen.all().into_iter().map(|heard| heard.is).collect();
    let [Is::Pushed(changes), Is::Sent(sent), ..] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(changes, sent);
    let kinds = (changes.inserts, changes.updates, changes.deletes);
    assert_eq!(kinds, (2, 1, 1));
    assert_eq!(
        seen.of("orders"),
        [
            "pushed 1 with 4 at Some(\"out\")",
            "sent 4 at out",
            "pushed 0 with 0 at None"
        ]
    );
}

/// `orders` with the port of [`Typed`], and with this transform at it.
async fn typed_orders(transforms: Vec<TransformEntry>) -> (Host, Arc<Seen>) {
    let (mut host, seen) = watched();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        let mut ports = Ports::default();
        typed(&mut ports);
        plan.ports = ports;
        plan.transforms.insert("out".to_owned(), transforms);
    });
    host.begins("orders").await;
    (host, seen)
}

#[tokio::test(start_paused = true)]
async fn f3_a_refused_push_is_told_with_its_reason() {
    let (mut host, seen) = one_reader(10).await;
    let source = host.script("orders");
    let out = source.outputs().await.expect("`run`");
    // The name that the author gave is no port, so it is not told.
    out.push("other", orders(["1"]))
        .await
        .expect_err("no such port");
    assert_eq!(seen.of("orders"), ["refused NoSuchPort at None"]);

    source.push_as_of("out", 5, orders(["1"])).await.expect("5");
    seen.of("orders");
    let refused = source.push_as_of("out", 4, orders(["2"])).await;
    refused.expect_err("4 is before 5");
    let expected = "refused WrongPosition at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);

    let state = out.state_to_write();
    let mut of_the_graph = state.map("\0ports.in.transforms[0]");
    of_the_graph.put("1", 1).await.expect("the push refuses it");
    let refused = out.push("out", orders(["2"])).and_state(state).await;
    refused.expect_err("a map of the graph");
    assert_eq!(seen.of("orders"), ["refused NotStorable at None"]);

    host.command("orders", Command::Stop);
    host.push("2").await.expect_err("the switch is off");
    let expected = "refused SwitchedOff at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);

    host.command("orders", Command::Start);
    quiet().await;
    host.stop("orders").await;
    out.push("out", orders(["2"])).await.expect_err("stopped");
    let expected = "refused NotRunning at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);
    out.push("other", orders(["2"])).await.expect_err("stopped");
    assert_eq!(seen.of("orders"), ["refused NotRunning at None"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn f3_a_push_that_the_store_does_not_take_is_told() {
    let store = Arc::new(Fragile::default());
    let (mut host, seen) = watched();
    let state = store.clone();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| plan.state = Some(state));
    host.begins("orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    store.panics_at(WRITE);
    let pushed = out.push("out", orders(["1"])).with_state("last", 1).await;
    pushed.expect_err("a panic of the store");
    let expected = "refused Store at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);
    assert!(matches!(host.failure("orders").await, Failure::State(_)));
}

#[tokio::test(start_paused = true)]
async fn c3_a_record_that_does_not_fit_the_schema_is_told_at_its_port() {
    let (host, seen) = typed_orders(Vec::new()).await;
    let pushed = host.script("orders").push("out", wrong("1")).await;
    pushed.expect_err("not a number");
    let expected = "refused Schema at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);

    // The same in a step, which then sends the right record.
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    host.add_with::<Typed>("big-orders", 10, json!({"corrects": true}), |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    let pushed = host.script("orders").push("out", wrong("1")).await;
    pushed.expect("`orders` promises nothing");
    quiet().await;
    assert_eq!(
        seen.of("big-orders"),
        [
            "took in",
            "began 1 of in",
            expected,
            "processed 1 of in",
            "sent 1 at out",
            "ended in Done"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn c3_a_record_that_a_transform_refuses_is_told_at_its_port() {
    let decoder = json!({ "kind": "decoder", "config": {
        "encodingType": "base64", "targetProperty": "total", "onError": "fail" } });
    let entry = serde_json::from_value(decoder).expect("a transform");
    let (host, seen) = typed_orders(vec![entry]).await;
    let change = Change::insert(Node::new("Order", "1").set("total", "%%"));
    let pushed = host.script("orders").push("out", change).await;
    pushed.expect_err("no base64");
    let expected = "refused Transform at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);
}

// ---- A step

#[tokio::test(start_paused = true)]
async fn c6_a_step_tells_its_record_its_changes_and_its_times() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let store = Arc::new(Store::default());
    host.add_with::<Counted>("big-orders", 10, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(index_store(&store));
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    let gate = host.script("email").hold_step();
    store.commit.set();
    let pushed = host.script("orders").push("out", orders(["1", "2"])).await;
    pushed.expect("a push");
    store.commit.entered().await;
    sleep(Duration::from_millis(30)).await;
    store.commit.release();
    gate.entered().await.expect("a step");
    sleep(Duration::from_millis(20)).await;
    gate.release();
    quiet().await;

    let ms = Duration::from_millis;
    let done = StepOutcome::Done;
    assert_eq!(seen.steps("big-orders"), [(done, ms(30), Some(ms(30)))]);
    assert_eq!(seen.steps("email"), [(done, ms(20), None)]);
    // Since the push of `orders`, and not since the record of `big-orders`.
    assert_eq!(seen.since_pushes("big-orders"), [Some(ms(30))]);
    assert_eq!(seen.since_pushes("email"), [Some(ms(50))]);
    // The record that `email` got, and no other.
    let its = host.script("email").records()[0].id().clone();
    let of_email = seen.all().into_iter().filter(|heard| heard.is_of("email"));
    let records = of_email.filter_map(|heard| match heard.is {
        Is::Began(record) | Is::Ended(Ended { record, .. }) => Some(record),
        _ => None,
    });
    assert_eq!(records.collect::<Vec<_>>(), [its.clone(), its]);
    let expected = [
        "took in",
        "began 2 of in",
        "processed 2 of in",
        "sent 2 at out",
        "ended in Done",
    ];
    assert_eq!(seen.of("big-orders"), expected);
    let [.., processed, _, ended] = expected;
    let expected = ["took in", "began 2 of in", processed, ended];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn c6_a_failed_step_and_its_retry_are_two_steps_and_one_record() {
    let (mut host, seen) = one_reader(10).await;
    let email = host.script("email");
    email.fail_next(Hook::Step, Error::retryable("no answer"));
    host.push("1").await.expect("a push");
    assert!(matches!(host.failure("email").await, Failure::Step { .. }));
    assert_eq!(
        seen.of("email"),
        ["took in", "began 1 of in", "ended in Failed"]
    );
    host.stops_now("email", StopMode::Abort).await;
    host.start("email").await;
    quiet().await;
    assert_eq!(
        seen.of("email"),
        [
            "took in",
            "began 1 of in",
            "processed 1 of in",
            "ended in Done"
        ]
    );
}

/// `joined` has the order of `left` when the one of `right` comes, and sends both then.
#[tokio::test(start_paused = true)]
async fn c6_a_join_has_the_time_of_the_record_that_caused_the_step() {
    let (mut host, seen) = watched();
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    let two = json!({ "inputs": ["l", "r"] });
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    host.add_with::<ScriptedModel>("joined", 10, two, empty);
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    host.reaction("email", "joined").await;
    let both = |record: &Record| match record.port() {
        "r" => orders(["l1", "r1"]),
        _ => Changes::default(),
    };
    host.script("joined").sends("out", both);
    let email = host.script("email").hold_step();
    host.push_at("left", "l1", 1).await;
    sleep(Duration::from_secs(10)).await;
    host.push_at("right", "r1", 2).await;
    email.entered().await.expect("a step");
    sleep(Duration::from_secs(3)).await;
    email.release();
    quiet().await;
    assert_eq!(host.received("email"), ["l1", "r1"]);
    assert_eq!(seen.since_pushes("joined"), [Some(Duration::ZERO); 2]);
    let three = Duration::from_secs(3);
    assert_eq!(seen.since_pushes("email"), [Some(three)]);
}

/// A stop drops the step. Each beginning has one end all the same.
#[tokio::test(start_paused = true)]
async fn a11_a_step_that_is_dropped_is_told_as_undone() {
    let (mut host, seen) = one_reader(10).await;
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("a step");
    host.fail("email").await;
    let steps: Vec<_> = seen.steps("email").iter().map(|step| step.0).collect();
    assert_eq!(steps, [StepOutcome::Undone]);
    assert_eq!(seen.since_pushes("email"), [None]);
    assert!(seen.only("email", "processed").is_empty());
}

/// The commit was good, but the reader had lost its place meanwhile.
#[tokio::test(start_paused = true)]
async fn s3_a_step_that_is_committed_too_late_is_told_as_undone() {
    let (mut host, seen) = watched();
    host.source("orders", 1).await;
    let store = Arc::new(Store::default());
    host.add_with::<Counted>("big-orders", 10, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(index_store(&store));
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    host.push("2").await.expect("a push");
    store.commit.release();
    quiet().await;
    assert_eq!(
        seen.of("big-orders"),
        [
            "slow in of orders out",
            "took in",
            "began 1 of in",
            "lost in of orders out",
            "ended in Undone"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn c5_a_late_record_is_told_once() {
    let (mut host, seen) = watched();
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    host.add_with::<ScriptedReaction>("joined", 1, json!({"inputs": ["l", "r"]}), |plan| {
        plan.start = Start::Empty;
    });
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    host.push_at("right", "20", 20).await;
    quiet().await;
    // It is tried twice, and it is one late record.
    host.script("joined")
        .fail_next(Hook::Step, Error::retryable("no answer"));
    host.push_at("left", "10", 10).await;
    host.failure("joined").await;
    host.stops_now("joined", StopMode::Abort).await;
    host.start("joined").await;
    assert_eq!(host.flow_of("joined").late, 1);
    let told = seen.of("joined");
    let processed = told.iter().filter(|told| told.starts_with("processed"));
    let processed: Vec<_> = processed.collect();
    assert_eq!(processed, ["processed 1 of r", "processed 1 of l late"]);
    let began = told.iter().filter(|told| *told == "began 1 of l late");
    assert_eq!(began.count(), 2);
}

#[tokio::test(start_paused = true)]
async fn c10_a_notice_is_told_under_its_own_name() {
    let (mut host, seen) = watched();
    host.source("orders", 100).await;
    host.add_with::<ScriptedModel>("big-orders", 100, json!({"notices": ["due"]}), |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    let model = host.script("big-orders");
    model.push_when(Record::is_notice);
    model.notify("due", "look", Duration::from_secs(60));
    host.push("1").await.expect("a push");
    quiet().await;
    seen.of("big-orders");
    sleep(Duration::from_secs(61)).await;
    assert_eq!(
        seen.of("big-orders"),
        [
            "notice at due",
            "took due notice",
            "began 1 of due notice",
            "processed 1 of due notice",
            "sent 1 at out",
            "ended due Done"
        ]
    );
    // The component begins again with the sender of its notices, and that is one beginning.
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    quiet().await;
    assert_eq!(seen.of("big-orders"), ["began again"]);
}

// ---- The readers and the buffers

#[tokio::test(start_paused = true)]
async fn s4_a_slow_reader_is_told_once_until_it_catches_up() {
    let (host, seen) = one_reader(3).await;
    for round in 0..2 {
        let gate = host.script("email").hold_step();
        for order in 0..3 {
            let order = format!("{round}-{order}");
            host.push(&order).await.expect("a push");
            quiet().await;
        }
        gate.entered().await.expect("the step has begun");
        assert_eq!(seen.only("email", "slow"), ["slow in of orders out"]);
        gate.release();
        quiet().await;
        assert!(seen.only("email", "slow").is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn s3_a_lost_place_is_told_once() {
    let (mut host, seen) = one_reader(2).await;
    for round in 0..2 {
        let _gate = host.script("email").hold_step();
        for order in 0..6 {
            let order = format!("{round}-{order}");
            host.push(&order).await.expect("a push");
            quiet().await;
        }
        assert!(matches!(
            host.failure("email").await,
            Failure::LostItsPlace(_)
        ));
        host.fail("email").await;
        // The next round is another loss.
        host.start("email").await;
        let told = seen.only("email", "lost");
        assert_eq!(told, ["lost in of orders out"], "{round}");
    }
}

#[tokio::test(start_paused = true)]
async fn g9_a_place_lost_while_stopped_is_told_once() {
    let (mut host, seen) = one_reader(2).await;
    host.stop("email").await;
    for order in ["1", "2", "3", "4"] {
        host.push(order).await.expect("a push");
    }
    assert_eq!(seen.only("email", "lost"), ["lost in of orders out"]);
    host.start("email").await;
    assert!(matches!(
        host.failure("email").await,
        Failure::LostItsPlace(_)
    ));
    host.fail("email").await;
    host.start("email").await;
    host.push("5").await.expect("a push");
    assert!(seen.only("email", "lost").is_empty());
}

/// The starting data needs a record from before the place of the reader.
#[tokio::test(start_paused = true)]
async fn s3_a_place_that_a_load_loses_is_told_once() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let source = host.script("orders");
    for position in 1..=3 {
        let pushed = source.push_as_of("out", position, orders(["1"])).await;
        pushed.expect("a push");
    }
    source.present_state_as_of(2, orders(["1"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let (failure, loads) = host.failure_and_loads("email").await;
    assert!(
        matches!(failure, Failure::LostItsPlace(_)) && loads,
        "{failure}"
    );
    host.stops_now("email", StopMode::Abort).await;
    let pushed = source.push_as_of("out", 4, orders(["4"])).await;
    pushed.expect("a push");
    let expected = ["load", "lost in of orders out", "load Failed"];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn s8_a_resize_is_told_with_its_size() {
    let (mut host, seen) = one_reader(4).await;
    let _gate = host.script("email").hold_step();
    host.pushes(["1", "2", "3"]).await;
    let port = host.script("orders").outputs().await.expect("`run`");
    let port = port.port("out").expect("a port");
    seen.of("orders");
    for size in [8, 8, 1] {
        port.resize(size).await.expect("a size");
    }
    assert_eq!(seen.of("orders"), ["resized out to 8", "resized out to 1"]);
    // The smaller buffer has no room for the record that `email` is at.
    assert_eq!(seen.only("email", "lost"), ["lost in of orders out"]);
    host.failure("email").await;
}

// ---- The beginnings

/// An object that gives the data up is one beginning of its component, when that has begun before,
/// and one of each reader below it (B7).
#[tokio::test(start_paused = true)]
async fn g6_an_object_that_gives_the_data_up_is_told_once() {
    let (mut host, seen) = watched();
    for name in ["orders", "big-orders"] {
        match name {
            "orders" => host.add::<ScriptedSource>(name, 10),
            _ => {
                host.add_with::<ScriptedModel>(name, 10, json!({}), |plan| {
                    plan.start = Start::Empty;
                });
                host.connect(name, "orders");
            }
        }
        // It has not begun yet.
        host.build(name, false);
        host.build(name, false);
        host.start(name).await;
    }
    host.reaction("email", "big-orders").await;
    let all = ["orders", "big-orders", "email"];
    let again = || all.map(|name| seen.only(name, "began again").len());
    assert_eq!(again(), [0, 0, 0]);

    host.stop("big-orders").await;
    host.build("big-orders", true);
    host.start("big-orders").await;
    quiet().await;
    assert_eq!(again(), [0, 0, 0]);

    host.stop("big-orders").await;
    // The first of them never runs. `email` runs, so it begins again with each.
    host.build("big-orders", false);
    host.build("big-orders", false);
    host.start("big-orders").await;
    quiet().await;
    assert_eq!(again(), [0, 1, 2]);

    // With other ports the two objects are exchanged.
    gets_ports(&mut host, &["small", "out"]).await;
    quiet().await;
    assert_eq!(again(), [0, 1, 1]);

    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    quiet().await;
    assert_eq!(again(), [1, 1, 1]);

    // The data goes with the object, and the next one comes later.
    host.stop("big-orders").await;
    host.object_gone("big-orders").expect("it is gone");
    host.build("big-orders", false);
    host.start("big-orders").await;
    quiet().await;
    assert_eq!(again(), [0, 1, 1]);
}

/// A component that loads again has thrown its data away already, so an object that comes during that
/// load gives up nothing more. Each of the two gets one, in both orders.
#[tokio::test(start_paused = true)]
async fn g6_an_object_that_comes_while_its_component_loads_again_is_not_told() {
    for names in [["big-orders", "email"], ["email", "big-orders"]] {
        let (mut host, seen) = watched();
        host.source("orders", 10).await;
        host.add_with::<ScriptedModel>("big-orders", 10, json!({}), |plan| {
            plan.start = Start::Empty;
        });
        host.connect("big-orders", "orders");
        host.begins("big-orders").await;
        host.add::<ScriptedBootstrapProvider>("left", 1);
        host.begins("left").await;
        let start = Start::FromProvider(id("left"));
        host.starts::<ScriptedReaction>("email", "big-orders", start)
            .await;
        quiet().await;
        let load = host.script("left").hold(Hook::Provide);
        for name in names {
            host.stop(name).await;
            host.build(name, false);
            host.start_now(name).await;
            load.entered().await.expect("`email` loads");
        }
        let again = names.map(|name| seen.only(name, "began again").len());
        assert_eq!(again, [1, 1], "{names:?}");
        load.release();
    }
}

/// The log has data of them, so they have begun before this process.
#[tokio::test(start_paused = true)]
async fn lg4_an_object_that_gives_up_the_data_of_the_log_is_told() {
    let mut graph = Logged::line(1).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph.ends().await;
    let seen = Arc::<Seen>::default();
    let options = Options {
        graph_time: Some(BEGIN),
        watcher: Some(seen.clone()),
        ..Options::default()
    };
    let begun = graph.tries_next(1, options).await;
    begun.expect("the graph begins");
    graph.all_go_on(&["orders"]).await;
    graph.host.build("big-orders", false);
    graph.is_stored().await;
    graph.host.start("big-orders").await;
    graph.all_go_on(&["email"]).await;
    let all = ["orders", "big-orders", "email"];
    let again = all.map(|name| seen.only(name, "began again").len());
    assert_eq!(again, [0, 1, 1]);
}

/// The graph takes the push before the store has it. `big-orders` gets the order at once, and
/// `email` only what the store has.
#[tokio::test(start_paused = true)]
async fn l3_the_wait_for_the_store_is_in_the_time_since_the_push() {
    let seen = Arc::<Seen>::default();
    let options = Options {
        watcher: Some(seen.clone()),
        ..Options::default()
    };
    let graph = Logged::line_with(5, options).await;
    let held = graph.disk.hold_stored();
    let push = graph.push_beside("orders", "o1");
    held.entered().await.expect("asked");
    sleep(Duration::from_secs(5)).await;
    held.release();
    push.await.expect("no panic").expect("a push");
    graph.is_stored().await;
    assert_eq!(seen.since_pushes("big-orders"), [Some(Duration::ZERO)]);
    let five = Duration::from_secs(5);
    assert_eq!(seen.since_pushes("email"), [Some(five)]);
}

/// The log has the order, and not when it was pushed: the clock of that process is gone.
#[tokio::test(start_paused = true)]
async fn l4_a_record_from_the_log_has_no_time() {
    let mut graph = Logged::line(1).await;
    let step = graph.host.script("big-orders").hold_step();
    graph.host.push("o1").await.expect("a push");
    step.entered().await.expect("a step");
    graph.ends().await;
    let seen = Arc::<Seen>::default();
    let options = Options {
        graph_time: Some(BEGIN),
        watcher: Some(seen.clone()),
        ..Options::default()
    };
    let begun = graph.tries_next(1, options).await;
    begun.expect("the graph begins");
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    graph.host.push("o2").await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    // What `big-orders` makes of the first one in this process has no time either.
    for name in ["big-orders", "email"] {
        let outcomes = seen.ends(name).map(|step| step.outcome);
        assert!(outcomes.eq([StepOutcome::Done; 2]), "{name}");
        let times = [None, Some(Duration::ZERO)];
        assert_eq!(seen.since_pushes(name), times, "{name}");
    }
}

/// The ports of a component have changed while no process was there. So it begins again with the
/// first write of the next one, and each reader below it when that runs.
#[tokio::test(start_paused = true)]
async fn lg3_a_component_with_other_ports_in_a_new_process_is_told() {
    let all = ["orders", "big-orders", "email"];
    let mut graph = Logged::line(1).await;
    let (one, two) = (["out"].as_slice(), ["out", "more"].as_slice());
    for (orders, big_orders, expected) in [
        (one, one, [0, 0, 0]),
        (one, two, [0, 1, 1]),
        (one, two, [0, 0, 0]),
        (two, two, [1, 1, 1]),
    ] {
        with_outputs(&mut graph, big_orders);
        let settings = json!({ "outputs": orders });
        let plan = Host::plan::<ScriptedSource>("orders", 100, &settings, |_| {});
        *graph.host.plan_of("orders") = plan;
        graph.host.settings("orders", settings);
        graph.ends().await;
        let seen = Arc::<Seen>::default();
        let options = Options {
            graph_time: Some(BEGIN),
            watcher: Some(seen.clone()),
            ..Options::default()
        };
        let begun = graph.tries_next(1, options).await;
        begun.expect("the graph begins");
        graph.is_stored().await;
        // It has begun with nothing, so this object of it gives up nothing more.
        graph.host.build("orders", expected[0] == 0);
        graph.is_stored().await;
        graph.host.start("orders").await;
        graph.all_go_on(&["big-orders", "email"]).await;
        let again = all.map(|name| seen.only(name, "began again").len());
        assert_eq!(again, expected, "{orders:?} {big_orders:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn b2_a_load_tells_its_changes() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let many: Changes = (0..150).map(|n| order(&n.to_string(), 1)).collect();
    host.script("orders").present_state(many);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    // Nothing of a load is a step.
    let expected = ["load", "loaded 100 of in", "loaded 50 of in", "load Done"];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn b3_a_load_that_fails_or_is_given_up_has_one_end() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    host.add::<ScriptedBootstrapProvider>("left", 1);
    host.begins("left").await;
    let provider = host.script("left");
    provider.provide(orders(["1"]));
    provider.fail_next(Hook::Provide, Error::retryable("no answer"));
    let start = Start::FromProvider(id("left"));
    host.starts::<ScriptedReaction>("email", "orders", start)
        .await;
    host.failure("email").await;
    host.stops_now("email", StopMode::Abort).await;
    assert_eq!(seen.of("email"), ["load", "load Failed"]);

    // A stop in the middle, and then the whole load.
    let gate = provider.hold(Hook::Provide);
    host.start_now("email").await;
    gate.entered().await.expect("it is asked");
    sleep(Duration::from_millis(40)).await;
    host.stop("email").await;
    let took = seen.all().into_iter().find_map(|heard| match heard.is {
        Is::LoadEnded(took) => Some(took),
        _ => None,
    });
    assert_eq!(took, Some(Duration::from_millis(40)));
    assert_eq!(seen.of("email"), ["load", "load GivenUp"]);
    gate.release();
    host.start("email").await;
    let expected = ["load", "loaded 1 of in", "load Done"];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn b4_a_record_that_passes_without_a_step_is_marked() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let source = host.script("orders");
    source.present_state_as_of(2, orders(["1", "2"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    seen.of("email");
    for position in 2..=3 {
        let pushed = source.push_as_of("out", position, orders(["n"])).await;
        pushed.expect("a push");
    }
    quiet().await;
    assert_eq!(
        seen.of("email"),
        [
            "took in",
            "processed 1 of in without a step",
            "took in",
            "began 1 of in",
            "processed 1 of in",
            "ended in Done"
        ]
    );
}

/// What the watcher was told of each number, summed.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
struct Sums {
    sent: u64,
    processed: u64,
    late: u64,
}

fn sums(told: &[Heard]) -> BTreeMap<&'static str, Sums> {
    let mut sums = BTreeMap::<_, Sums>::new();
    for heard in told {
        // No memory graph has a moment of the graph.
        let component = heard.component.as_ref().expect("a component");
        let sum = sums.entry(name(component)).or_default();
        match &heard.is {
            Is::Sent(_) => sum.sent += 1,
            Is::Processed { notice, late } => {
                sum.processed += u64::from(!notice);
                sum.late += u64::from(*late);
            }
            _ => {}
        }
    }
    sums
}

/// The same numbers, as the runner has them.
fn numbers(host: &Host, name: &str) -> Sums {
    let ports = host.runner.ports_of(&id(name)).expect("a component");
    Sums {
        sent: ports.outputs.iter().map(|port| port.sent).sum(),
        processed: ports.inputs.iter().filter_map(|port| port.position).sum(),
        late: host.flow_of(name).late,
    }
}

#[tokio::test(start_paused = true)]
async fn b7_the_increase_goes_on_when_the_numbers_begin_again() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    let told = seen.all();
    let again = told
        .iter()
        .filter(|heard| matches!(heard.is, Is::BeganAgain));
    let again = again.filter_map(|heard| heard.component.as_ref());
    let again: Vec<_> = again.map(name).collect();
    assert_eq!(again, ["orders", "big-orders", "email"]);
    host.pushes(["4", "5"]).await;
    quiet().await;
    let sums = sums(&seen.all());
    for name in ["orders", "big-orders"] {
        assert_eq!((numbers(&host, name).sent, sums[name].sent), (2, 5));
    }
    for name in ["big-orders", "email"] {
        let processed = (numbers(&host, name).processed, sums[name].processed);
        assert_eq!(processed, (2, 5));
    }
}

#[tokio::test(start_paused = true)]
async fn the_increases_add_up_to_the_numbers_of_the_runner() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    let model = host.script("big-orders");
    model.push_when(|record| record.changes()[0].number("total") >= Some(50.0));
    for n in 0..100_u64 {
        // Every tenth order is older than the one before it.
        let time = if n % 10 == 9 { n - 5 } else { n };
        let change = order(&n.to_string(), n as i64).at(SourceTime::from_millis(time));
        let pushed = host.script("orders").push("out", change).await;
        pushed.expect("a push");
    }
    quiet().await;
    let sums = sums(&seen.all());
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(numbers(&host, name), sums[name], "{name}");
    }
    let all = Sums {
        sent: 50,
        processed: 100,
        late: 10,
    };
    assert_eq!(sums["big-orders"], all);
}

// ---- The watcher is code of the host

/// Asks the runner for everything at each moment, and for the ports when it is asked.
#[derive(Default)]
struct Asks {
    runner: Arc<OnceLock<Weak<Runner>>>,
    answers: Arc<Mutex<Vec<(u64, usize)>>>,
    /// How many OUT ports the runner had for the component at each question. None: it had no
    /// such component yet.
    before: Mutex<Vec<Option<usize>>>,
}

/// The same for one component.
struct AsksOfIt {
    component: ComponentId,
    runner: Arc<OnceLock<Weak<Runner>>>,
    answers: Arc<Mutex<Vec<(u64, usize)>>>,
}

impl Watcher for Asks {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let runner = self.runner.get().and_then(Weak::upgrade)?;
        let before = match runner.ports_of(of.component) {
            Ok(ports) => Some(ports.outputs.len()),
            Err(RunnerError::UnknownComponent(_)) => None,
            Err(other) => panic!("{other}"),
        };
        self.before.lock_recover().push(before);
        Some(Arc::new(AsksOfIt {
            component: of.component.clone(),
            runner: self.runner.clone(),
            answers: self.answers.clone(),
        }))
    }
}

impl ComponentWatcher for AsksOfIt {
    fn sees(&self, _: Moment<'_>) {
        let Some(runner) = self.runner.get().and_then(Weak::upgrade) else {
            return;
        };
        let component = &self.component;
        let flow = runner.flow_of(component).expect("its flow");
        let ports = runner.ports_of(component).expect("its ports");
        for port in &ports.outputs {
            runner.readers(component, &port.name).expect("its readers");
        }
        self.answers
            .lock_recover()
            .push((flow.late, ports.outputs.len()));
    }
}

#[tokio::test(start_paused = true)]
async fn a_watcher_that_asks_the_runner_does_not_hang() {
    let asks = Arc::<Asks>::default();
    let mut host = hears(asks.clone());
    let runner = Arc::clone(&host.runner);
    asks.runner.set(Arc::downgrade(&runner)).expect("once");
    line(&mut host).await;
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    // Two for a push, five for a step of `big-orders`, four for one of `email`, and nothing
    // is lost while the watcher asks.
    assert_eq!(asks.answers.lock_recover().len(), 3 * (2 + 5 + 4));
}

/// The questions come in the calls of the controller.
#[tokio::test(start_paused = true)]
async fn the_watcher_is_asked_without_the_lock() {
    let asks = Arc::<Asks>::default();
    let mut host = hears(asks.clone());
    let runner = Arc::clone(&host.runner);
    asks.runner.set(Arc::downgrade(&runner)).expect("once");
    line(&mut host).await;
    gets_ports(&mut host, &["small", "out"]).await;
    // It is asked before the graph takes the call.
    let before = asks.before.lock_recover().clone();
    assert_eq!(before, [None, None, None, Some(1)]);
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
}

/// Panics when it is asked about `big-orders`.
#[derive(Default)]
struct PanicsWhenAsked(Seen);

impl Watcher for PanicsWhenAsked {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        assert_ne!(*of.component, id("big-orders"), "a panic of the watcher");
        self.0.watches(of)
    }
}

#[tokio::test(start_paused = true)]
async fn a_watcher_that_panics_when_it_is_asked_stops_nothing() {
    let watcher = Arc::<PanicsWhenAsked>::default();
    let mut host = hears(watcher.clone());
    line(&mut host).await;
    host.pushes(["1", "2"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    let seen = &watcher.0;
    assert!(seen.of("big-orders").is_empty());
    assert_eq!(seen.only("orders", "sent").len(), 2);
    assert_eq!(seen.only("email", "processed").len(), 2);
    host.no_event().await;
}

/// Wants neither of the two moments that one can do without.
#[derive(Default)]
struct WantsLess(Seen);

struct LessOfIt(Arc<dyn ComponentWatcher>);

impl Watcher for WantsLess {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        // Nobody wants to hear of `orders`.
        let seen = self.0.watches(of).filter(|_| *of.component != id("orders"));
        seen.map(|seen| Arc::new(LessOfIt(seen)) as Arc<dyn ComponentWatcher>)
    }
}

impl ComponentWatcher for LessOfIt {
    fn sees(&self, moment: Moment<'_>) {
        // `Seen` keeps the record of a step from its beginning, and there is none.
        if !matches!(moment, Moment::StepEnded { .. }) {
            self.0.sees(moment);
        }
    }

    fn wants_takes(&self) -> bool {
        false
    }

    fn wants_beginnings(&self) -> bool {
        false
    }
}

#[tokio::test(start_paused = true)]
async fn who_wants_no_takes_hears_none() {
    let less = Arc::<WantsLess>::default();
    let (mut host, all) = watched();
    let mut quieter = hears(less.clone());
    for host in [&mut host, &mut quieter] {
        line(host).await;
        host.pushes(["1", "2"]).await;
        quiet().await;
    }
    assert!(less.0.of("orders").is_empty());
    for name in ["big-orders", "email"] {
        let mut expected = all.of(name);
        assert!(expected.contains(&"took in".to_owned()));
        let is_left_out = |told: &str| {
            let mut words = ["took", "began", "ended"].into_iter();
            words.any(|word| told.starts_with(word))
        };
        expected.retain(|told| !is_left_out(told));
        assert_eq!(less.0.of(name), expected);
    }
}

/// Hears everything, and `orders` wants no times of its pushes.
#[derive(Default)]
struct TimesNoOrders(Seen);

struct Untimed(Arc<dyn ComponentWatcher>);

impl Watcher for TimesNoOrders {
    fn watches(&self, of: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let seen = self.0.watches(of)?;
        match *of.component == id("orders") {
            true => Some(Arc::new(Untimed(seen))),
            false => Some(seen),
        }
    }
}

impl ComponentWatcher for Untimed {
    fn sees(&self, moment: Moment<'_>) {
        self.0.sees(moment);
    }

    fn wants_push_times(&self) -> bool {
        false
    }
}

#[tokio::test(start_paused = true)]
async fn who_does_not_want_the_time_gets_none() {
    let untimed = Arc::<TimesNoOrders>::default();
    let (mut host, seen) = watched();
    let mut other = hears(untimed.clone());
    let now = Some(Duration::ZERO);
    for (host, seen, expected) in [(&mut host, &*seen, now), (&mut other, &untimed.0, None)] {
        line(host).await;
        host.push("1").await.expect("a push");
        quiet().await;
        for name in ["big-orders", "email"] {
            assert_eq!(seen.since_pushes(name), [expected], "{name}");
        }
    }
}

/// Panics at every moment, and counts them.
#[derive(Default, Clone)]
struct Panics(Arc<Mutex<usize>>);

impl Watcher for Panics {
    fn watches(&self, _: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        Some(Arc::new(self.clone()))
    }
}

impl ComponentWatcher for Panics {
    fn sees(&self, _: Moment<'_>) {
        *self.0.lock_recover() += 1;
        panic!("a panic of the watcher");
    }
}

#[tokio::test(start_paused = true)]
async fn a_watcher_that_panics_does_not_stop_the_graph() {
    let panics = Panics::default();
    let mut host = hears(Arc::new(panics.clone()));
    line(&mut host).await;
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    assert_eq!(*panics.0.lock_recover(), 3 * (2 + 5 + 4));
    host.no_event().await;

    // It hears of the end of the step while the panic of the step unwinds, and panics there.
    host.script("email").panic_next(Hook::Step);
    host.push("4").await.expect("a push");
    let failure = host.failure("email").await;
    assert!(matches!(failure, Failure::Panicked(_)), "{failure}");
    host.push("5").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders").len(), 5);
}

/// A step that panics has failed.
#[tokio::test(start_paused = true)]
async fn s5_a_step_that_panics_is_told_as_failed() {
    let (mut host, seen) = one_reader(10).await;
    host.script("email").panic_next(Hook::Step);
    host.push("1").await.expect("a push");
    host.failure("email").await;
    let expected = ["took in", "began 1 of in", "ended in Failed"];
    assert_eq!(seen.of("email"), expected);
}

/// On several threads, with a watcher that all of them call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_moments_of_one_component_come_in_their_order() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    for n in 0..500 {
        host.push(&n.to_string()).await.expect("a push");
    }
    let email = host.script("email");
    email.wait_records(500).await.expect("every record");
    host.runner.idle().await.expect("no work");
    // After this nothing more is told: the last step can end after its record was seen.
    host.runner.close().await;
    let one = |told: &[&str]| -> Vec<String> {
        let all = std::iter::repeat_n(told, 500).flatten();
        all.map(|told| (*told).to_owned()).collect()
    };
    let took = ["took in", "began 1 of in", "processed 1 of in"];
    let [took, began, processed] = took;
    let (sent, ended) = ("sent 1 at out", "ended in Done");
    let model = one(&[took, began, processed, sent, ended]);
    assert_eq!(seen.of("big-orders"), model);
    assert_eq!(seen.of("email"), one(&[took, began, processed, ended]));
    let source = one(&["pushed 1 with 1 at Some(\"out\")", sent]);
    assert_eq!(seen.of("orders"), source);
}
