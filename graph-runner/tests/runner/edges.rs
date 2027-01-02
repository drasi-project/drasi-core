// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The two edges of a graph with a log (L3, A15, L6): a push of a source is answered when the
//! store has it, and a reaction gets a record, and takes its place, only when the store has
//! it. `disk` is the script of the store, and no test here waits for a time.

use std::{
    fmt::Debug,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc,
    },
};

use drasi_contracts::{contract::prelude::*, Role};
use drasi_core_types::interface::{GraphLog, LogPart};
use drasi_graph_runner::{
    Command, ComponentPlan, Doing, EndedBy, Failure, Options, RunnerError, Start, StartedBy,
};
use drasi_scripted_components::{ScriptedModel, ScriptedReaction, ScriptedSource, WAIT};
use serde_json::json;
use tokio::{task::JoinHandle, time::timeout};

use crate::{
    host::{id, orders, quiet, Host},
    logged::{has_ended, waits, Logged},
    one_write::count_in,
    watch::Seen,
};

pub type Push = JoinHandle<Result<(), PushError>>;

/// The answer of a push beside the test. The clock is paused, so one that never comes fails
/// the test at once.
pub async fn answer(push: Push) -> Result<(), PushError> {
    let answer = timeout(WAIT, push).await;
    answer.expect("the push has an answer").expect("no panic")
}

/// `orders`, which feeds `email`: both Running, and the store has everything.
async fn pair(steps_behind: usize, buffer: usize) -> Logged {
    let mut graph = Logged::new(steps_behind).await;
    graph.source("orders", buffer).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    graph
}

impl Logged {
    /// How many records `orders` has sent.
    pub fn pushed(&self) -> u64 {
        let ports = self.host.runner.ports_of(&id("orders"));
        ports.expect("the ports").outputs[0].sent
    }

    /// The component is in the graph and connected, and has an object that does not run.
    pub async fn is_built<C: Component>(&mut self, name: &str, sender: &str) {
        self.is_stored().await;
        self.host.add::<C>(name, 100);
        self.is_stored().await;
        self.host.connect(name, sender);
        self.is_stored().await;
        self.host.build(name, false);
        self.is_stored().await;
    }

    pub fn doing(&self, name: &str) -> Doing {
        self.host.flow_of(name).doing
    }
}

async fn holds(log: &dyn GraphLog, order: &str) -> bool {
    let rows = log.scan(&LogPart::Flow, &[], None, 1000).await;
    let mut rows = rows.expect("a scan").into_iter();
    rows.any(|(_, value)| {
        let mut parts = value.windows(order.len());
        parts.any(|part| part == order.as_bytes())
    })
}

fn is_the_failed_store<T: Debug>(answer: &Result<T, PushError>) {
    let is_it = matches!(answer, Err(PushError::Store(cause))
        if cause.to_string().contains("lets this write fail"));
    assert!(is_it, "{answer:?}");
}

fn is_another_role(refused: &Result<(), RunnerError>, name: &str) -> bool {
    matches!(refused, Err(RunnerError::OtherRole { component, .. }) if component == name)
}

// ---- A push

#[tokio::test(start_paused = true)]
async fn l3_a_push_returns_when_the_store_has_the_record() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 100).await;
        let before = graph.disk.writes();
        let (write, stored) = (graph.disk.hold_write(), graph.disk.hold_stored());
        let push = graph.push_beside("orders", "o1");
        write.entered().await.expect("the push");
        quiet().await;
        // The graph has it, and the store does not.
        assert_eq!((graph.pushed(), graph.disk.writes()), (1, before));
        assert!(!push.is_finished());
        write.release();
        stored.entered().await.expect("the write is applied");
        quiet().await;
        assert_eq!(graph.disk.writes(), before + 1);
        assert!(!push.is_finished(), "applied is not stored");
        stored.release();
        answer(push).await.expect("a push");
        assert_eq!(graph.now().not_stored, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn l3_two_pushes_at_once_are_each_answered_for_their_own_write() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    let (one, two) = (graph.disk.hold_write(), graph.disk.hold_write());
    let first = graph.push_beside("orders", "o1");
    let second = graph.push_beside("orders", "o2");
    one.entered().await.expect("the first push");
    quiet().await;
    assert_eq!(graph.pushed(), 2);
    assert!(!first.is_finished() && !second.is_finished());
    one.release();
    answer(first).await.expect("the first push");
    two.entered().await.expect("the second push");
    quiet().await;
    assert!(!second.is_finished());
    two.release();
    answer(second).await.expect("the second push");
}

/// C6: it sends no record, and its state is a write all the same.
#[tokio::test(start_paused = true)]
async fn l3_a_push_of_nothing_with_a_value_waits_too() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    let outputs = graph.host.script("orders").outputs().await.expect("a run");
    let held = graph.disk.hold_write();
    let mut push = Box::pin(async move {
        let push = outputs.push("out", Changes::new());
        push.with_state("last", 7).await
    });
    assert!(waits(&mut push).await);
    held.entered().await.expect("the push");
    quiet().await;
    assert!(waits(&mut push).await);
    assert_eq!(graph.pushed(), 0);
    held.release();
    push.await.expect("a push");
    let log = graph.opens_again().await;
    assert_eq!(count_in(&*log, "orders", "last").await, Some(7));
}

#[tokio::test(start_paused = true)]
async fn l3_f3_a_refused_push_is_answered_at_once() {
    // With room on the line, and without.
    for steps_behind in [5, 1] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 100).await;
        let script = graph.host.script("orders");
        script
            .push_as_of("out", 7, orders(["o0"]))
            .await
            .expect("a push");
        graph.is_stored().await;
        let held = graph.disk.hold_write();
        let taken = script.push_as_of("out", 8, orders(["o1"]));
        let mut taken = Box::pin(taken);
        assert!(waits(&mut taken).await);
        held.entered().await.expect("the push");
        // B4: a position before the last one, and none after there was one.
        let mut before = Box::pin(script.push_as_of("out", 3, orders(["o2"])));
        let mut without = Box::pin(script.push("out", orders(["o2"])));
        let mut no_port = Box::pin(script.push("lines", orders(["o2"])));
        for refused in [
            futures_util::poll!(&mut before),
            futures_util::poll!(&mut without),
        ] {
            let wrong = matches!(
                refused,
                std::task::Poll::Ready(Err(PushError::WrongPosition { .. }))
            );
            assert!(wrong, "{refused:?}");
        }
        let refused = futures_util::poll!(&mut no_port);
        let no_such = matches!(
            refused,
            std::task::Poll::Ready(Err(PushError::NoSuchPort { .. }))
        );
        assert!(no_such, "{refused:?}");
        if steps_behind > 1 {
            // F3: the switch is off, and the store has not heard of it.
            graph.host.command("orders", Command::Stop);
            let mut off = Box::pin(script.push_as_of("out", 9, orders(["o2"])));
            let refused = futures_util::poll!(&mut off);
            let is_off = matches!(
                refused,
                std::task::Poll::Ready(Err(PushError::SwitchedOff(_)))
            );
            assert!(is_off, "{refused:?}");
        }
        held.release();
        taken.await.expect("the graph had it");
    }
}

#[tokio::test(start_paused = true)]
async fn l3_a_push_whose_answer_is_cut_leaves_a_whole_step() {
    let graph = pair(1, 100).await;
    let script = graph.host.script("orders");
    let (one, two) = (graph.disk.hold_write(), graph.disk.hold_write());
    let mut cut = Box::pin(script.push("out", orders(["o1"])));
    assert!(waits(&mut cut).await);
    // The line is full, so nothing of this one is in the graph.
    let mut nothing = Box::pin(script.push("out", orders(["never"])));
    assert!(waits(&mut nothing).await);
    drop(cut);
    drop(nothing);
    one.entered().await.expect("the push that was cut");
    let next = graph.push_beside("orders", "o2");
    quiet().await;
    one.release();
    two.entered().await.expect("the write after it");
    quiet().await;
    assert!(!next.is_finished(), "that was the answer of another push");
    two.release();
    answer(next).await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
}

#[tokio::test(start_paused = true)]
async fn l3_a_push_fails_when_the_store_fails() {
    for steps_behind in [0, 1, 4] {
        let seen = Arc::new(Seen::default());
        let options = Options {
            watcher: Some(seen.clone()),
            ..Options::default()
        };
        let mut graph = Logged::with(steps_behind, options).await;
        graph.source("orders", 100).await;
        graph.reads::<ScriptedReaction>("email", "orders").await;
        seen.of("orders");
        let held = graph.disk.hold_write();
        graph.disk.fail_write(1);
        let pushes = ["o1", "o2"].map(|order| graph.push_beside("orders", order));
        held.entered().await.expect("the push");
        quiet().await;
        let taken = graph.pushed();
        held.release();
        for push in pushes {
            is_the_failed_store(&answer(push).await);
        }
        // What the graph took is told once: no refusal comes after it.
        let told = seen.of("orders");
        let count = |what: &str| told.iter().filter(|it| it.starts_with(what)).count() as u64;
        assert_eq!((count("sent"), count("refused")), (taken, 2 - taken));
        let mut refused = told.iter().filter(|it| it.starts_with("refused"));
        assert!(refused.all(|it| it == "refused Store at Some(\"out\")"));
        has_ended(&mut graph, &["orders", "email"]).await;
        assert_eq!(graph.host.received("email"), Vec::<String>::new());
    }
}

/// `noAcceptedChangeIsTakenBack`. The process ends before the store calls a write stored, and
/// after that without an answer.
#[tokio::test(start_paused = true)]
async fn l3_l4_a_crash_loses_no_push_that_was_answered() {
    for answer_is_lost in [false, true] {
        let mut graph = Logged::new(4).await;
        graph.source("orders", 100).await;
        // The buffer keeps each record for it.
        graph.has_a_paused_reader("orders").await;
        for order in ["order-1", "order-2"] {
            answer(graph.push_beside("orders", order))
                .await
                .expect("a push");
        }
        if answer_is_lost {
            graph.disk.crash_after_write(1);
        } else {
            graph.disk.crash_at_write(1);
        }
        let lost = answer(graph.push_beside("orders", "order-3")).await;
        assert!(matches!(lost, Err(PushError::Store(_))), "{lost:?}");
        let log = graph.opens_again().await;
        assert!(holds(&*log, "order-1").await && holds(&*log, "order-2").await);
        assert_eq!(holds(&*log, "order-3").await, answer_is_lost);
    }
}

/// The graph has the record, so only the store says how the push ends.
#[tokio::test(start_paused = true)]
async fn l3_a_push_is_answered_by_the_store_after_its_component_stopped() {
    for (leaves, fails) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut graph = Logged::new(20).await;
        graph.source("orders", 100).await;
        let held = graph.disk.hold_write();
        if fails {
            graph.disk.fail_write(1);
        }
        let push = graph.push_beside("orders", "o1");
        held.entered().await.expect("the push");
        graph.host.stop("orders").await;
        if leaves {
            graph.host.leaves("orders").await;
            graph.host.runner.remove(&id("orders")).expect("removed");
            // Another component gets its place in the flow.
            graph.host.add::<ScriptedSource>("returns", 1);
        }
        quiet().await;
        assert!(!push.is_finished());
        held.release();
        let answer = answer(push).await;
        if fails {
            is_the_failed_store(&answer);
        } else {
            answer.expect("the store has it");
            graph.is_stored().await;
        }
    }
}

/// `close` gives the store every step first.
#[tokio::test(start_paused = true)]
async fn l3_a_runner_that_closes_leaves_no_push_without_an_answer() {
    let graph = pair(1, 100).await;
    let held = graph.disk.hold_write();
    let [taken, waiting] = ["o1", "o2"].map(|order| graph.push_beside("orders", order));
    held.entered().await.expect("the push");
    quiet().await;
    let runner = graph.host.runner.clone();
    let mut closes = Box::pin(runner.close());
    assert!(waits(&mut closes).await);
    held.release();
    timeout(WAIT, closes).await.expect("it closes");
    answer(taken).await.expect("the graph had it");
    // The other one has an answer, whatever the graph did with it.
    let _ = answer(waiting).await;
}

#[tokio::test(start_paused = true)]
async fn m1_a_push_in_a_memory_graph_returns_when_the_graph_has_it() {
    let host = Host::two_readers(10).await;
    // S3: a reader that does not go on changes nothing.
    let gate = host.script("email").hold_step();
    for order in ["o1", "o2", "o3"] {
        let mut push = Box::pin(host.push(order));
        assert!(!waits(&mut push).await, "{order}");
    }
    quiet().await;
    assert_eq!(host.received("audit"), ["o1", "o2", "o3"]);
    gate.release();
}

// ---- What a reaction gets

#[tokio::test(start_paused = true)]
async fn l3_a_reaction_gets_a_record_only_when_the_store_has_it() {
    let graph = Logged::line(5).await;
    let (one, two) = (graph.disk.hold_write(), graph.disk.hold_write());
    let push = graph.push_beside("orders", "o1");
    one.entered().await.expect("the push");
    quiet().await;
    // The model needs no store, and `email` waits for what the model sent.
    assert_eq!(graph.host.received("big-orders"), ["o1"]);
    assert_eq!(graph.host.received("email"), Vec::<String>::new());
    assert_eq!(graph.now().waiting, [id("email")]);
    let runner = graph.host.runner.clone();
    let mut idle = Box::pin(runner.idle());
    assert!(waits(&mut idle).await);
    one.release();
    two.entered().await.expect("the step");
    quiet().await;
    assert_eq!(graph.host.received("email"), Vec::<String>::new());
    assert!(waits(&mut idle).await, "`email` waits for the store");
    two.release();
    idle.await.expect("idle");
    assert_eq!(graph.host.received("email"), ["o1"]);
    assert_eq!(graph.now().waiting, []);
    answer(push).await.expect("a push");
}

#[tokio::test(start_paused = true)]
async fn l3_f2_a_drain_of_a_reaction_ends_after_the_records_that_waited() {
    let mut graph = pair(5, 100).await;
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2"]);
    held.entered().await.expect("the push");
    quiet().await;
    let stops = graph.host.runner.stops(&id("email"), StopMode::Drain);
    stops.expect("the line has room");
    graph.host.nothing_came("email").await;
    assert_eq!(graph.now().waiting, [id("email")]);
    held.release();
    graph.host.gets_back("email").await;
    assert_eq!(graph.host.ended_by("email"), EndedBy::Stop(StopMode::Drain));
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    pushes.await.expect("pushed");
}

#[tokio::test(start_paused = true)]
async fn l3_s1_a_reaction_behind_a_stopped_sender_still_gets_what_it_had_sent() {
    let mut graph = pair(9, 100).await;
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2"]);
    held.entered().await.expect("the push");
    quiet().await;
    graph.host.stop("orders").await;
    quiet().await;
    assert_eq!(graph.host.received("email"), Vec::<String>::new());
    assert_eq!(graph.now().waiting, [id("email")]);
    held.release();
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    pushes.await.expect("pushed");
}

#[tokio::test(start_paused = true)]
async fn l3_a_notice_reaches_a_reaction_only_when_the_store_has_it() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    graph.is_stored().await;
    let ports = json!({"notices": ["due"]});
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    let host = &mut graph.host;
    host.add_with::<ScriptedReaction>("email", 1, ports, empty);
    graph.is_stored().await;
    graph.host.connect("email", "orders");
    graph.begins("email").await;
    let email = graph.host.script("email");
    let minute = Duration::from_secs(60);
    email.notify("due", "look", minute);
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let notices = || {
        let records = email.records();
        records.iter().filter(|record| record.is_notice()).count()
    };
    let held = graph.disk.hold_write();
    // The clock of the graph brings the notice, and the store is held.
    tokio::time::sleep(minute).await;
    held.entered().await.expect("the notice");
    quiet().await;
    assert_eq!((notices(), graph.now().not_stored), (0, 1));
    assert_eq!(graph.now().waiting, [id("email")]);
    held.release();
    graph.is_stored().await;
    assert_eq!(notices(), 1);
}

/// The flow learns the role from the plan, so an object that the flow would take for something
/// else is refused.
#[tokio::test(start_paused = true)]
async fn l3_a_reaction_that_the_flow_does_not_know_does_not_run() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    graph.is_stored().await;
    let as_a = |role: Role| {
        Host::plan::<ScriptedReaction>("email", 1, &json!({}), |plan| {
            (plan.start, plan.role) = (Start::Empty, role);
        })
    };
    graph
        .host
        .add_with::<ScriptedReaction>("email", 1, json!({}), |plan| {
            (plan.start, plan.role) = (Start::Empty, Role::ContinuousModel);
        });
    graph.is_stored().await;
    graph.host.connect("email", "orders");
    graph.is_stored().await;
    assert!(is_another_role(
        &graph.host.try_build("email", false),
        "email"
    ));
    // Another plan does not make it one.
    let replanned = graph.host.runner.replan(as_a(Role::Reaction));
    assert!(is_another_role(&replanned, "email"), "{replanned:?}");
    let same = graph.host.runner.replan(as_a(Role::ContinuousModel));
    same.expect("a new plan");
    graph.is_stored().await;
    assert!(is_another_role(
        &graph.host.try_build("email", false),
        "email"
    ));
}

/// A plan that takes the place of another one tells the flow the role again.
#[tokio::test(start_paused = true)]
async fn l3_a_reaction_with_a_new_plan_is_still_one() {
    let mut graph = Logged::new(9).await;
    graph.source("orders", 100).await;
    graph.is_stored().await;
    graph.host.add::<ScriptedReaction>("email", 1);
    graph.is_stored().await;
    graph.host.connect("email", "orders");
    graph.is_stored().await;
    let plan = Host::plan::<ScriptedReaction>("email", 1, &json!({}), |plan| {
        plan.start = Start::Empty;
        plan.reorder_window = Duration::from_secs(1);
    });
    graph.host.runner.replan(plan).expect("a new plan");
    graph.begins("email").await;
    let held = graph.disk.hold_write();
    let push = graph.push_beside("orders", "o1");
    held.entered().await.expect("the push");
    quiet().await;
    assert_eq!(graph.host.received("email"), Vec::<String>::new());
    held.release();
    answer(push).await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1"]);
}

#[tokio::test(start_paused = true)]
async fn l3_an_object_of_another_role_than_its_plan_is_refused() {
    let logged = Logged::new(9).await;
    logged.is_stored().await;
    for mut host in [Host::new(), logged.host] {
        let role = |role: Role| {
            move |plan: &mut ComponentPlan| {
                (plan.start, plan.role) = (Start::Empty, role);
            }
        };
        host.add_with::<ScriptedReaction>("email", 1, json!({}), role(Role::ContinuousModel));
        host.add_with::<ScriptedModel>("big-orders", 1, json!({}), role(Role::Reaction));
        host.add_with::<ScriptedSource>("orders", 1, json!({}), role(Role::Source));
        for name in ["email", "big-orders"] {
            let refused = host.try_build(name, false);
            assert!(is_another_role(&refused, name), "{refused:?}");
        }
        host.try_build("orders", false).expect("a source is one");
    }
}

// ---- The place of a reaction

#[tokio::test(start_paused = true)]
async fn a15_a_reaction_that_starts_empty_waits_for_every_step_of_its_sender() {
    let mut graph = Logged::new(9).await;
    graph.source("orders", 100).await;
    graph.is_built::<ScriptedReaction>("email", "orders").await;
    graph
        .is_built::<ScriptedModel>("big-orders", "orders")
        .await;
    let (one, two) = (graph.disk.hold_write(), graph.disk.hold_write());
    let pushes = graph.pushes_beside(["o1", "o2"]);
    one.entered().await.expect("the first push");
    quiet().await;
    graph.host.start("email").await;
    // Another component goes on, and a model waits for no store.
    graph.host.start("big-orders").await;
    assert_eq!(graph.doing("email"), Doing::Starts);
    assert_eq!(graph.doing("big-orders"), Doing::Processes);
    assert_eq!(graph.now().waiting, [id("email")]);
    assert_eq!(graph.host.times_ready("email").await, 0);
    one.release();
    two.entered().await.expect("the second push");
    quiet().await;
    // Every step: the first one is not enough.
    assert_eq!(graph.doing("email"), Doing::Starts);
    two.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(graph.doing("email"), Doing::Processes);
    assert_eq!(graph.host.times_ready("email").await, 1);
    // B1: it has what was pushed after its place.
    graph.host.push("o3").await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o3"]);
    assert_eq!(graph.host.times_ready("email").await, 1);
    graph.host.no_event().await;
}

/// More pushes than the line has room for, each again as soon as it has its answer.
#[tokio::test(start_paused = true)]
async fn a15_a_reaction_begins_under_a_sender_that_never_pauses() {
    for steps_behind in [1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 100).await;
        graph.is_built::<ScriptedReaction>("email", "orders").await;
        let mut held = graph.disk.hold_write();
        let ends = Arc::new(AtomicBool::new(false));
        let pushers: Vec<_> = (0..steps_behind + 2)
            .map(|_| {
                let (script, ends) = (graph.host.script("orders"), ends.clone());
                tokio::spawn(async move {
                    while !ends.load(SeqCst) {
                        script.push("out", orders(["o"])).await.expect("a push");
                    }
                })
            })
            .collect();
        held.entered().await.expect("a push");
        let email = graph.host.object("email");
        email.hooks().start().await.expect("`start`");
        let object = graph.host.take_object("email");
        let runner = graph.host.runner.clone();
        let start = tokio::spawn(async move {
            // The refusal of a start has the object, as in the runner.
            #[allow(clippy::result_large_err)]
            let runs = runner.with_room(object, |runner, object| {
                runner.runs(object, StartedBy::Person)
            });
            runs.await.map_err(|refused| refused.error)
        });
        // One write at a time, until the start has its place on the line. It waits beside the
        // pushes, and who of them is first is chance.
        for _ in 0..200 {
            quiet().await;
            if start.is_finished() {
                break;
            }
            let next = graph.disk.hold_write();
            held.release();
            next.entered().await.expect("the next write");
            held = next;
        }
        start.await.expect("no panic").expect("it runs");
        let (sent, on_the_line) = (graph.pushed(), graph.now().not_stored);
        let mut answers = 0;
        while graph.doing("email") != Doing::Processes {
            assert_eq!(graph.pushed(), sent, "its sender is held");
            assert!(answers < on_the_line, "it waits longer than for the line");
            let next = graph.disk.hold_write();
            held.release();
            answers += 1;
            next.entered().await.expect("the next write");
            held = next;
            quiet().await;
        }
        assert_eq!(graph.host.times_ready("email").await, 1);
        // The pushes that waited go on.
        held.release();
        let email = graph.host.script("email");
        email.wait_records(10).await.expect("ten records");
        assert!(graph.pushed() > sent);
        ends.store(true, SeqCst);
        for pusher in pushers {
            timeout(WAIT, pusher)
                .await
                .expect("it ends")
                .expect("pushed");
        }
        graph.is_stored().await;
        graph.host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a15_a_sender_is_held_only_while_the_store_is_the_cause() {
    let mut graph = Logged::new(9).await;
    graph.source("orders", 100).await;
    graph.source("returns", 100).await;
    graph.is_built::<ScriptedReaction>("email", "orders").await;
    graph.host.command("email", Command::Stop);
    graph.is_stored().await;
    let held = graph.disk.hold_write();
    let mut pushes = vec![graph.push_beside("orders", "o1")];
    held.entered().await.expect("the push");
    graph.host.start("email").await;
    // Its switch is off: that is no wait for the store.
    pushes.push(graph.push_beside("orders", "o2"));
    quiet().await;
    assert_eq!(graph.pushed(), 2);
    graph.host.command("email", Command::Start);
    pushes.push(graph.push_beside("orders", "o3"));
    pushes.push(graph.push_beside("returns", "r1"));
    quiet().await;
    assert_eq!(graph.pushed(), 2, "now it is the only cause");
    let returned = graph.host.runner.ports_of(&id("returns"));
    let returned = returned.expect("the ports").outputs[0].sent;
    assert_eq!(returned, 1, "`email` does not read it");
    // The cause goes away with the start: the next push does not wait for the store to go on, and
    // the one before it goes first.
    graph.host.command("email", Command::Stop);
    pushes.push(graph.push_beside("orders", "o4"));
    quiet().await;
    assert_eq!(graph.pushed(), 4);
    held.release();
    for push in pushes {
        answer(push).await.expect("a push");
    }
    graph.is_stored().await;

    // A memory graph holds nobody, and the reaction has its place at once.
    let mut host = Host::new();
    host.source("orders", 100).await;
    host.add::<ScriptedReaction>("email", 1);
    host.connect("email", "orders");
    host.build("email", false);
    host.push("o1").await.expect("a push");
    host.start_now("email").await;
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    assert!(!waits(&mut Box::pin(host.push("o2"))).await);
}

/// `email` reads `orders`, which is built last, and `returns`, whose pushes the store does not
/// have yet.
#[tokio::test(start_paused = true)]
async fn g10_a15_a_reaction_waits_for_the_object_first_and_then_for_the_store() {
    let mut graph = Logged::new(9).await;
    graph.source("returns", 100).await;
    graph.host.add::<ScriptedSource>("orders", 100);
    graph.is_stored().await;
    let inputs = json!({"inputs": ["o", "r"]});
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    graph
        .host
        .add_with::<ScriptedReaction>("email", 1, inputs, empty);
    graph.is_stored().await;
    graph.host.connect_to("email", "o", "orders");
    graph.is_stored().await;
    graph.host.connect_to("email", "r", "returns");
    graph.begins("email").await;
    let returned = |graph: &Logged| {
        let ports = graph.host.runner.ports_of(&id("returns"));
        ports.expect("the ports").outputs[0].sent
    };
    let waits_for = |graph: &Logged| graph.host.flow_of("email").senders_without_an_object;

    // The object is the cause: the store lacks the pushes of `returns`, and nobody is held.
    let held = graph.disk.hold_write();
    let mut pushes = vec![graph.push_beside("returns", "r1")];
    held.entered().await.expect("the push");
    pushes.push(graph.push_beside("returns", "r2"));
    quiet().await;
    assert_eq!(returned(&graph), 2);
    assert_eq!(graph.doing("email"), Doing::Starts);
    assert_eq!(waits_for(&graph), [id("orders")]);
    assert_eq!(graph.now().waiting, []);

    // With the object the store is the cause, and holds the senders (A15).
    graph.host.build("orders", false);
    assert_eq!(graph.doing("email"), Doing::Starts);
    assert_eq!(waits_for(&graph), []);
    pushes.push(graph.push_beside("returns", "r3"));
    quiet().await;
    assert_eq!(returned(&graph), 2);
    assert!(graph.now().waiting.contains(&id("email")));
    assert_eq!(graph.host.times_ready("email").await, 0);

    held.release();
    for push in pushes {
        answer(push).await.expect("a push");
    }
    graph.is_stored().await;
    // S1: it has its place, and `orders` does not run yet.
    assert_eq!(graph.doing("email"), Doing::Waits);
    assert_eq!(graph.host.times_ready("email").await, 1);
    // B1: it has what was pushed after its place.
    graph.host.start("orders").await;
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["r3"]);
    graph.host.no_event().await;
}

// ---- L6: a record that the store does not have is not dropped

#[tokio::test(start_paused = true)]
async fn l6_a_push_that_would_drop_an_unstored_record_waits() {
    for buffer in [1, 2] {
        let graph = pair(9, buffer).await;
        let held = graph.disk.hold_write();
        let pushes = ["o1", "o2", "o3"].map(|order| graph.push_beside("orders", order));
        held.entered().await.expect("the first push");
        quiet().await;
        // The line has room for more, and the buffer has not.
        assert_eq!(graph.pushed(), buffer as u64);
        assert_eq!(graph.now().not_stored, buffer);
        assert_eq!(graph.now().waiting, [id("orders"), id("email")]);
        held.release();
        for push in pushes {
            answer(push).await.expect("a push");
        }
        assert_eq!(graph.pushed(), 3);
    }
}

/// The answer that ends the wait of the second push makes the first record ready for `email`,
/// which only needs its turn, and is not lost.
#[tokio::test(start_paused = true)]
async fn l6_a_reader_that_only_needs_its_turn_is_not_lost_after_the_wait() {
    let mut graph = pair(9, 1).await;
    let pushes = graph.pushes_beside(["o1", "o2"]);
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    graph.host.no_event().await;
}

/// L2: with one place on the line, the source that has its answer is not always the first to
/// take it: `big-orders` and `email` have their steps too.
#[tokio::test(start_paused = true)]
async fn l2_l3_a_source_that_pushes_in_a_loop_leaves_room_on_the_line() {
    for steps_behind in [0, 1] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 4).await;
        graph.reads::<ScriptedModel>("big-orders", "orders").await;
        graph.reads::<ScriptedReaction>("email", "big-orders").await;
        for _ in 0..30 {
            graph.host.push("o").await.expect("a push");
        }
        graph.is_stored().await;
        assert_eq!(graph.host.received("email").len(), 30);
        graph.host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn l6_a_step_that_would_drop_an_unstored_record_waits() {
    let mut graph = Logged::new(9).await;
    graph.source("orders", 100).await;
    graph.is_stored().await;
    graph.host.add::<ScriptedModel>("big-orders", 1);
    graph.is_stored().await;
    graph.host.connect("big-orders", "orders");
    graph.begins("big-orders").await;
    graph.reads::<ScriptedReaction>("email", "big-orders").await;
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2"]);
    held.entered().await.expect("the push");
    quiet().await;
    let sent = |graph: &Logged| {
        let ports = graph.host.runner.ports_of(&id("big-orders"));
        ports.expect("the ports").outputs[0].sent
    };
    assert_eq!(sent(&graph), 1);
    // Two pushes and one step.
    assert_eq!(graph.now().not_stored, 3);
    assert_eq!(graph.now().waiting, [id("big-orders"), id("email")]);
    held.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(sent(&graph), 2);
    assert_eq!(graph.host.received("big-orders"), ["o1", "o2"]);
}

#[tokio::test(start_paused = true)]
async fn l6_s8_a_smaller_buffer_waits_for_the_store() {
    let graph = pair(9, 3).await;
    let _step = graph.host.script("email").hold_step();
    let port = graph.host.script("orders").port("out").await;
    let port = port.expect("a port");
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2", "o3"]);
    held.entered().await.expect("the push");
    quiet().await;
    let mut resize = Box::pin(port.resize(1));
    assert!(waits(&mut resize).await);
    assert_eq!(port.size(), 3);
    held.release();
    resize.await.expect("a size");
    assert_eq!(port.size(), 1);
    pushes.await.expect("pushed");
}

/// The store has everything. The reader that does not go on is in error, and no push waits.
#[tokio::test(start_paused = true)]
async fn l6_s3_a_slow_reader_does_not_hold_the_sender() {
    let mut graph = pair(9, 1).await;
    let step = graph.host.script("email").hold_step();
    for order in ["o1", "o2", "o3"] {
        answer(graph.push_beside("orders", order))
            .await
            .expect("a push");
    }
    let failure = graph.host.failure("email").await;
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
    assert_eq!(graph.pushed(), 3);
    step.release();
}
