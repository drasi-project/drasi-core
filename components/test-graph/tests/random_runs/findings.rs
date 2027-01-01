// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the random runs found, each as the smallest test that shows it, without a seed.
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`.
//!
//! The findings 16, 21 and 36 are left here, and five more in `findings/snapshots.rs`. Each of
//! their tests has an `ignore` with the number. A test without one shows what holds.
//!
//! [`Run::ends_with`] is where the random runs leave finding 21 out, and with finding 16 a script
//! goes on. No run leaves finding 36 out. A repair takes the `ignore` of its test and its part of
//! these functions away.

mod snapshots;

use std::time::{Duration, Instant};

use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::{Cause, ChangeEnd, Flow, Problem},
};
use drasi_test_graph::{
    prelude::{json, Change, Error, Node, Result},
    Hook, Keep, TestGraph, WAIT,
};

use crate::{
    graphs::{Graph, BUILDING_COMFORT},
    run::{Checked, Finding, Run, Seen},
    script::{Edit, Fails, Line},
};

impl Run<'_> {
    /// The finding that ends the script here, because what the graph does next is wrong.
    pub fn ends_with(&self, seen: &Seen) -> Option<&'static str> {
        let runs = |it: &usize| seen.state(*it) == Some(LifecycleState::Running);
        let mut running = self.graph.all().filter(runs);
        let has_it = running.any(|it| self.has_its_old_object(seen, it));
        has_it.then_some("finding 21")
    }

    /// Finding 21: a reader that had not run since a sender last came gets a new object for the next
    /// one. That object could not be built, and the old one has no place at that sender.
    pub fn has_its_old_object(&self, seen: &Seen, reader: usize) -> bool {
        let is_old = seen.causes.iter().any(|cause| {
            let is_old = matches!(cause.problem, Problem::UpdateNotBuilt { .. });
            is_old && cause.component == self.graph.name_of(reader)
        });
        is_old
            && self.graph.reads(reader).iter().any(|sender| {
                self.there[*sender]
                    && self.has_not_read(reader, *sender)
                    && !seen.has_a_place(self.graph, reader, *sender)
            })
    }

    /// The graph is Changing while it has a step of its own to take (P12), and a `run` that goes
    /// on is none: it can fail at any time. The kit armed the end of a `run`, so it waits here
    /// until the graph has seen it.
    pub async fn the_runs_have_ended(&mut self) -> Checked {
        let arms = self.arms.iter().filter(|arm| arm.hook == Hook::Run);
        let arms: Vec<_> = arms.map(|arm| (arm.component, arm.number)).collect();
        let began = Instant::now();
        for (component, number) in arms {
            while began.elapsed() < Duration::from_secs(2) {
                let script = self.script(component);
                let is_another = match script.count(Hook::Run) {
                    count if count < number => script.has_begun_to_run(),
                    count => count > number,
                };
                let info = self.info(component).await?;
                if is_another || info.is_none_or(|it| it.state != LifecycleState::Running) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        Ok(())
    }
}

const ORDERS: &str = r"
  orders: {kind: test.source/scripted, ports: {out: {buffer: 2}}}
";
const BIG_ORDERS: &str = r"
  big-orders:
    kind: test.continuous-model/scripted
    ports: {out: {buffer: 2}}
    config: {inputs: [orders]SETTINGS}
    inputs: [{from: orders, toPort: orders}]
";
const EMAIL: &str = r"
  email:
    kind: test.reaction/scripted
    config: {inputs: [big-orders]SETTINGS}
    inputs: [{from: big-orders, toPort: big-orders}]
";

fn big_orders(settings: &str) -> String {
    format!(
        "continuousModels:{}",
        BIG_ORDERS.replace("SETTINGS", settings)
    )
}

fn email(settings: &str) -> String {
    format!("reactions:{}", EMAIL.replace("SETTINGS", settings))
}

async fn graph() -> Result<TestGraph> {
    let (big_orders, email) = (big_orders(""), email(""));
    let yaml = format!("version: 1\nsources:{ORDERS}{big_orders}{email}");
    let graph = TestGraph::from_yaml(yaml).not_started().await?;
    graph.script("big-orders").keep(Keep::Last);
    graph.start().await?;
    graph.settled().await?;
    Ok(graph)
}

const SENDERS: &str = r"
  orders: {kind: test.source/scripted, ports: {out: {buffer: 2}}}
  returns: {kind: test.source/scripted, ports: {out: {buffer: 2}}}
";

/// `email` reads two sources here.
async fn graph_of_two() -> Result<TestGraph> {
    let email = r"
  email:
    kind: test.reaction/scripted
    config: {inputs: [orders, returns]}
    inputs: [{from: orders, toPort: orders}, {from: returns, toPort: returns}]
";
    let yaml = format!("version: 1\nsources:{SENDERS}reactions:{email}");
    let graph = TestGraph::from_yaml(yaml).await?;
    graph.settled().await?;
    Ok(graph)
}

/// A finding under which the graph never settles needs no 20 s to show it.
async fn settles(graph: &TestGraph) -> Result<()> {
    let settled = tokio::time::timeout(Duration::from_secs(3), graph.settled()).await;
    settled.map_err(|_| Error::permanent("the graph does not settle"))?
}

/// Waits until the graph tells that the component is in this state.
async fn comes_to(graph: &TestGraph, name: &str, there: LifecycleState) -> Result<()> {
    let comes = async {
        while state(graph, name).await? != there {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        Ok(())
    };
    let came = tokio::time::timeout(WAIT, comes).await;
    came.map_err(|_| Error::permanent(format!("`{name}` is not {there} after {WAIT:?}")))?
}

fn put(entries: &str) -> Result<Request> {
    let definition = GraphDefinition::from_yaml(&format!("version: 1\n{entries}"));
    Ok(Request::merge(definition.map_err(Error::permanent)?))
}

fn without(name: &str) -> Request {
    Request::merge(GraphDefinition::default()).remove(name)
}

async fn push(graph: &TestGraph, ids: impl IntoIterator<Item = u32>) -> Result<()> {
    let orders = graph.script("orders");
    for id in ids {
        let order = Node::new("Order", id.to_string()).set("total", json!(id));
        orders.push("out", Change::insert(order)).await?;
    }
    Ok(())
}

async fn state(graph: &TestGraph, name: &str) -> Result<LifecycleState> {
    Ok(graph.core().component(name).await?.state)
}

/// `big-orders` holds a step while `orders` sends more than the buffer has room for.
async fn big_orders_is_too_slow(graph: &TestGraph) -> Result<()> {
    let gate = graph.script("big-orders").hold_step();
    push(graph, 1..=4).await?;
    gate.release();
    graph.settled().await
}

/// Whether something says that `big-orders` has failed.
fn says_so(causes: &[Cause]) -> bool {
    let mut causes = causes.iter();
    causes.any(|it| {
        let has_failed = matches!(it.problem, Problem::Failed { .. } | Problem::TooSlow { .. });
        it.component == "big-orders" && has_failed
    })
}

fn is_too_slow(causes: &[Cause]) -> bool {
    let mut causes = causes.iter();
    causes.any(|it| it.component == "big-orders" && matches!(it.problem, Problem::TooSlow { .. }))
}

/// How often a test tries a case that depends on the order of the tasks.
const TRIES: usize = 60;

/// Another moment in each try.
async fn a_moment(time: usize) {
    for _ in 0..time % 6 {
        tokio::time::sleep(Duration::from_micros(150)).await;
    }
}

// A change goes on after its answer. The graph then starts what ran when the change began, and
// `orders` with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p9_a_stop_during_a_change_is_carried_out() -> Result<()> {
    for time in 0..TRIES {
        let graph = graph().await?;
        let core = graph.core();
        let change = put(&email(", keptSetting: 1"))?.remove("big-orders");
        core.apply(change).await?;
        a_moment(time).await;
        core.stop_component("orders").await?;
        graph.settled().await?;
        assert_eq!(state(&graph, "orders").await?, LifecycleState::Stopped);
    }
    Ok(())
}

// The definition has not got the components any more, and the graph goes on with them. Nothing
// needs fixing, and a second removal is refused with `NotFound`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t3_a_removal_during_a_change_is_carried_out() -> Result<()> {
    for _ in 0..TRIES {
        let graph = graph().await?;
        let core = graph.core();
        let orders = ORDERS.replace("{buffer: 2}}", "{buffer: 2}}, config: {keptSetting: 1}");
        let all = format!(
            "sources:{orders}{}{}",
            big_orders(", keptSetting: 1"),
            email(", keptSetting: 1")
        );
        core.apply(put(&all)?).await?;
        core.apply(without("orders").remove("email")).await?;
        graph.settled().await?;
        assert!(core.component("orders").await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn t3_a_removal_goes_on_after_a_stop_that_failed() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let no_answer = Error::permanent("no answer");
    graph.script("email").fail_next(Hook::Stop, no_answer);
    core.apply(without("email")).await?;
    graph.settled().await?;
    assert_eq!(core.needs_fixing().await?.len(), 1);
    core.retry_component("email").await?;
    core.idle().await?;
    assert!(core.component("email").await.is_err());
    graph.settled().await
}

#[tokio::test]
async fn p13_a_failure_is_still_told_after_a_stop_that_failed() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let script = graph.script("big-orders");
    script.fail_next(Hook::Step, Error::permanent("no"));
    script.fail_next(Hook::Stop, Error::permanent("no answer"));
    push(&graph, 1..=1).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Stopping);
    core.retry_component("big-orders").await?;
    graph.settled().await?;
    let runs = state(&graph, "big-orders").await? == LifecycleState::Running;
    assert!(runs || says_so(&core.needs_fixing().await?));
    Ok(())
}

// It is the same for a reader that lost its place: nobody hears of it (S3, G9).
#[tokio::test]
async fn p13_a_failure_is_still_told_after_the_sender_left_and_came_back() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    big_orders_is_too_slow(&graph).await?;
    assert!(says_so(&core.needs_fixing().await?));
    core.apply(without("orders")).await?;
    graph.settled().await?;
    core.apply(put(&format!("sources:{ORDERS}"))?).await?;
    graph.settled().await?;
    let runs = state(&graph, "big-orders").await? == LifecycleState::Running;
    assert!(runs || says_so(&core.needs_fixing().await?));
    Ok(())
}

#[tokio::test]
async fn t1_a_live_setting_of_a_failed_component_is_accepted() -> Result<()> {
    let graph = graph().await?;
    let script = graph.script("big-orders");
    script.fail_next(Hook::Step, Error::permanent("no"));
    push(&graph, 1..=1).await?;
    graph.settled().await?;
    let live = put(&big_orders(", liveSetting: 1"))?;
    let refused = graph.core().apply(live).await.err();
    assert_eq!(refused.map(|error| error.to_string()), None);
    Ok(())
}

// The model keeps it Blocked (`requestStopBlocked`): Stopped means that it can start.
#[tokio::test]
async fn w3_a_reader_without_its_sender_is_blocked_after_a_stop() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.apply(without("orders")).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Blocked);
    core.stop_component("big-orders").await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Blocked);
    assert_eq!(core.needs_fixing().await?.len(), 1);
    Ok(())
}

// The change is accepted, and the graph waits for a start that nothing asks for.
#[tokio::test]
async fn p12_a_live_setting_of_a_blocked_reader_comes_to_a_rest() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.apply(without("orders")).await?;
    graph.settled().await?;
    core.apply(put(&big_orders(", liveSetting: 1"))?).await?;
    settles(&graph).await
}

// The model gives the component a new object, which stays Stopped (`requestStopDamaged`).
#[tokio::test]
async fn p9_a_stop_of_a_damaged_component_is_carried_out() -> Result<()> {
    let graph = graph().await?;
    graph.script("big-orders").panic_next(Hook::Step);
    push(&graph, 1..=1).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    graph.core().stop_component("big-orders").await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Stopped);
    Ok(())
}

// `big-orders` fails and loses its place before the graph tries it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p12_a_graph_that_tries_a_component_again_is_not_settled() -> Result<()> {
    for _ in 0..TRIES {
        let graph = graph().await?;
        let script = graph.script("big-orders");
        script.fail_next(Hook::Step, Error::retryable("not yet"));
        push(&graph, 1..=1).await?;
        script.wait_count(Hook::Stop, 1).await?;
        push(&graph, 2..=4).await?;
        graph.settled().await?;
        assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    }
    Ok(())
}

#[tokio::test]
async fn p5_a_reader_starts_again_when_both_senders_are_back() -> Result<()> {
    let graph = graph_of_two().await?;
    let core = graph.core();
    core.apply(without("orders")).await?;
    graph.settled().await?;
    core.apply(without("returns")).await?;
    graph.settled().await?;
    core.apply(put(&format!("sources:{SENDERS}"))?).await?;
    settles(&graph).await?;
    assert_eq!(state(&graph, "email").await?, LifecycleState::Running);
    Ok(())
}

// UF5: a component that keeps its data and lost its place while it was stopped for the switch
// is Failed, and says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uf5_a_place_lost_in_a_switch_is_told() -> Result<()> {
    for time in 0..TRIES {
        let graph = graph().await?;
        let core = graph.core();
        core.apply(put(&big_orders(", keptSetting: 1"))?).await?;
        a_moment(time).await;
        push(&graph, 1..=6).await?;
        graph.settled().await?;
        let runs = state(&graph, "big-orders").await? == LifecycleState::Running;
        assert!(runs || says_so(&core.needs_fixing().await?));
    }
    Ok(())
}

// `big-orders` loses its place while a stop of the user drains it: it is Failed, and it is not to
// run. So its next setting leaves it Stopped with a new object (`switchedNode`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uf5_a_new_object_of_a_stopped_reader_keeps_its_error() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let script = graph.script("big-orders");
    let step = script.hold_step();
    push(&graph, 1..=1).await?;
    step.entered().await?;
    let (stopped, lost) = tokio::join!(core.stop_component("big-orders"), async {
        comes_to(&graph, "big-orders", LifecycleState::Stopping).await?;
        push(&graph, 2..=5).await?;
        step.release();
        Ok::<_, Error>(())
    });
    lost?;
    assert!(stopped.is_err());
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    core.apply(put(&big_orders(", liveSetting: 1"))?).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Stopped);
    assert_eq!(script.count(Hook::Build), 2);
    // The first start tells the loss, and the second one ends it (G9).
    let _ = core.start_component("big-orders").await;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    assert!(is_too_slow(&core.needs_fixing().await?));
    let loads = graph.script("orders").count(Hook::PresentState);
    core.start_component("big-orders").await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Running);
    assert_eq!(graph.script("orders").count(Hook::PresentState), loads + 1);
    Ok(())
}

#[tokio::test]
async fn g9_a_stopped_reader_can_start_after_its_senders_came_back() -> Result<()> {
    for _ in 0..TRIES {
        let graph = graph_of_two().await?;
        let core = graph.core();
        core.stop_component("email").await?;
        push(&graph, 1..=4).await?;
        core.apply(without("orders").remove("returns")).await?;
        graph.settled().await?;
        core.apply(put(&format!("sources:{SENDERS}"))?).await?;
        graph.settled().await?;
        // The first start tells the loss, and the second one ends it.
        let _ = core.start_component("email").await;
        core.start_component("email")
            .await
            .map_err(Error::permanent)?;
    }
    Ok(())
}

// The first retry calls `stop` again, and the component has failed: its object is damaged. The
// user has not asked for a start.
#[tokio::test]
async fn p9_a_change_does_not_start_what_the_user_stopped() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    graph.script("big-orders").panic_next(Hook::Stop);
    assert!(core.stop_component("big-orders").await.is_err());
    core.retry_component("big-orders").await?;
    graph.settled().await?;
    core.apply(put(&big_orders(", setting: 1"))?).await?;
    graph.settled().await?;
    assert_ne!(state(&graph, "big-orders").await?, LifecycleState::Running);
    Ok(())
}

// Afterwards it is Blocked for good when `orders` is back, and nothing needs fixing.
#[tokio::test]
async fn p5_a_reader_that_keeps_its_old_object_is_blocked() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let no = Error::permanent("no");
    graph.script("big-orders").fail_next(Hook::Initialize, no);
    let change = put(&big_orders(", keptSetting: 1"))?.remove("orders");
    core.apply(change).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Blocked);
    Ok(())
}

/// `orders` leaves and comes back two times.
async fn orders_leaves_two_times(graph: &TestGraph, no: Option<Error>) -> Result<()> {
    let core = graph.core();
    for time in 1..=2 {
        core.apply(without("orders")).await?;
        graph.settled().await?;
        if let Some(no) = no.clone().filter(|_| time == 2) {
            graph.script("big-orders").fail_next(Hook::Initialize, no);
        }
        core.apply(put(&format!("sources:{ORDERS}"))?).await?;
        graph.settled().await?;
    }
    Ok(())
}

// Choice 37: a reader whose sender comes back is the same object. The first time it does.
#[tokio::test]
#[ignore = "finding 16: a stopped reader gets a new object when its sender comes back for the second time"]
async fn p5_a_stopped_reader_keeps_its_object_each_time() -> Result<()> {
    let graph = graph().await?;
    graph.core().stop_component("big-orders").await?;
    orders_leaves_two_times(&graph, None).await?;
    assert_eq!(graph.script("big-orders").count(Hook::Build), 1);
    Ok(())
}

// The new object ends the failure, and the graph starts it.
#[tokio::test]
#[ignore = "finding 16: a failed reader gets a new object, and runs, when its sender comes back for the second time"]
async fn p5_a_failed_reader_keeps_its_failure_each_time() -> Result<()> {
    let graph = graph().await?;
    big_orders_is_too_slow(&graph).await?;
    orders_leaves_two_times(&graph, None).await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    Ok(())
}

#[tokio::test]
async fn p9_a_second_build_does_not_start_what_the_user_stopped() -> Result<()> {
    let graph = graph().await?;
    let not_yet = Error::retryable("not yet");
    graph.core().stop_component("big-orders").await?;
    orders_leaves_two_times(&graph, Some(not_yet)).await?;
    assert_ne!(state(&graph, "big-orders").await?, LifecycleState::Running);
    Ok(())
}

/// `big-orders` loses its place while a step holds back its new live setting.
async fn too_slow_for_a_live_setting(graph: &TestGraph, wait: Option<Duration>) -> Result<()> {
    let gate = graph.script("big-orders").hold_step();
    push(graph, 1..=1).await?;
    gate.entered().await?;
    let live = put(&big_orders(", liveSetting: 1"))?;
    graph.core().apply(live).await?;
    if let Some(wait) = wait {
        tokio::time::sleep(wait).await;
    }
    push(graph, 2..=5).await?;
    gate.release();
    graph.settled().await
}

// `fix` says `ChangeDefinition`, each start fails, and a stop is accepted and changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn g9_a_place_lost_during_a_live_change_is_told() -> Result<()> {
    let graph = graph().await?;
    too_slow_for_a_live_setting(&graph, None).await?;
    assert!(says_so(&graph.core().needs_fixing().await?));
    Ok(())
}

/// `orders` gets its live setting first, and `big-orders` loses its place meanwhile. The turn of
/// `big-orders` comes while its `stop` goes on. Returns the revision of the change.
async fn big_orders_fails_before_its_turn(graph: &TestGraph, is_whole: bool) -> Result<u64> {
    let script = graph.script("big-orders");
    let step = script.hold_step();
    push(graph, 1..=1).await?;
    step.entered().await?;
    let is_given = graph.script("orders").hold(Hook::SettingsChanged);
    let orders = ORDERS.replace("{buffer: 2}}", "{buffer: 2}}, config: {liveSetting: 1}");
    let both = put(&format!(
        "sources:{orders}{}",
        big_orders(", liveSetting: 1")
    ))?;
    let change = graph.core().apply(both);
    let change = match is_whole {
        true => change.all_or_nothing(WAIT).await?,
        false => change.await?,
    };
    is_given.entered().await?;
    let stop = script.hold(Hook::Stop);
    push(graph, 2..=5).await?;
    step.release();
    stop.entered().await?;
    is_given.release();
    // The clock of these tests moves when no task can go on, so the turn of `big-orders` has
    // come.
    tokio::time::sleep(Duration::from_millis(1)).await;
    stop.release();
    graph.settled().await?;
    Ok(change.revision)
}

// The new object keeps the data, and the error with it (UF5, G9).
#[tokio::test(start_paused = true)]
async fn uf4_a_reader_that_failed_first_gets_its_setting_with_a_new_object() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    big_orders_fails_before_its_turn(&graph, false).await?;
    let script = graph.script("big-orders");
    assert_eq!(
        (script.count(Hook::Build), script.count(Hook::Start)),
        (2, 2)
    );
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    assert!(is_too_slow(&core.needs_fixing().await?));
    // A change of something else gives it nothing more (P4).
    core.apply(put(&email(", liveSetting: 1"))?).await?;
    graph.settled().await?;
    assert_eq!(script.count(Hook::Build), 2);
    Ok(())
}

// The failure puts the change back, and `big-orders` has the object from before it (rule 54).
#[tokio::test(start_paused = true)]
async fn uf4_a_reader_that_failed_first_keeps_its_object_when_the_change_goes_back() -> Result<()> {
    let graph = graph().await?;
    let revision = big_orders_fails_before_its_turn(&graph, true).await?;
    let ended = graph.core().settled(revision).await?.ended;
    assert!(matches!(ended, ChangeEnd::PutBack { .. }), "{ended:?}");
    let script = graph.script("big-orders");
    let first = script.objects()[0];
    assert!(!script.hooks().contains(&(Hook::Dispose, first)));
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    Ok(())
}

// Here the change has reached the component. In three tries of four it stays Quiesced, or
// Running without a step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest() -> Result<()> {
    for _ in 0..TRIES {
        let graph = graph().await?;
        too_slow_for_a_live_setting(&graph, Some(Duration::from_millis(5))).await?;
        let _ = graph.core().start_component("big-orders").await;
        settles(&graph).await?;
    }
    Ok(())
}

// P12 does not promise that `settled` waits for the end of a `run`: that is no step of the graph.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p12_a_graph_that_has_seen_a_run_fail_is_settled_and_says_so() -> Result<()> {
    for _ in 0..TRIES {
        let graph = graph().await?;
        let core = graph.core();
        core.stop_component("orders").await?;
        graph.script("orders").panic_next(Hook::Run);
        // The start can meet the failure already.
        let _ = core.start_component("orders").await;
        comes_to(&graph, "orders", LifecycleState::Failed).await?;
        graph.settled().await?;
        assert_eq!(state(&graph, "orders").await?, LifecycleState::Failed);
        let causes = core.needs_fixing().await?;
        assert!(causes.iter().any(|it| it.component == "orders"));
    }
    Ok(())
}

// The switch is off, so `big-orders` has not begun to read the `orders` that is back when that
// one leaves too. Then it gets a new object for the next one, which cannot be built.
#[tokio::test]
#[ignore = "finding 21: a reader whose new object for a sender that is back cannot be built runs on with its old object, and reads nothing of that sender"]
async fn g7_a_reader_with_its_old_object_reads_a_sender_that_is_back() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let no = Error::permanent("no");
    graph.script("big-orders").fail_next(Hook::Initialize, no);
    core.set_flow("big-orders", Flow::Off).await?;
    for _ in 1..=2 {
        core.apply(without("orders")).await?;
        graph.settled().await?;
        core.apply(put(&format!("sources:{ORDERS}"))?).await?;
        graph.settled().await?;
    }
    core.set_flow("big-orders", Flow::On).await?;
    graph.settled().await?;
    let runs = state(&graph, "big-orders").await? == LifecycleState::Running;
    let steps = graph.script("big-orders").count(Hook::Step);
    push(&graph, 1..=1).await?;
    graph.settled().await?;
    assert!(!runs || graph.script("big-orders").count(Hook::Step) > steps);
    Ok(())
}

// The second object of `big-orders` is there, and it waits for its start because `audit` is built.
// Then a change comes with which `big-orders` begins again. The second object starts all the same:
// the first one is disposed after that, and only then is there a place for the third one.
#[tokio::test(start_paused = true)]
async fn p12_a_component_begins_again_while_its_new_reader_is_built() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let stop = graph.script("big-orders").hold(Hook::Stop);
    core.apply(put(&big_orders(", keptSetting: 1"))?).await?;
    stop.entered().await?;
    let build = graph.script("audit").hold(Hook::Initialize);
    let audit = email("").replace("  email:", "  audit:");
    core.apply(put(&audit)?).await?;
    build.entered().await?;
    stop.release();
    // The clock of these tests moves when no task can go on, so the exchange is over.
    tokio::time::sleep(Duration::from_millis(1)).await;
    core.apply(put(&big_orders(", keptSetting: 1, setting: 1"))?)
        .await?;
    build.release();
    settles(&graph).await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Running);
    Ok(())
}

// The first start of the second object fails, and the graph is to try it again (P8). It does not,
// because the third object is to come, and that one waits for the first one as above.
#[tokio::test(start_paused = true)]
#[ignore = "8.2-quick-updates, B: finding 36, a component whose new object waits for a second try of its start gets a change with another object, and the graph never settles"]
async fn p8_p12_a_change_comes_while_a_new_object_waits_for_a_retry() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let script = graph.script("big-orders");
    script.fail_next(Hook::Start, Error::retryable("not yet"));
    core.apply(put(&big_orders(", keptSetting: 1"))?).await?;
    script.wait_count(Hook::Start, 2).await?;
    core.apply(put(&big_orders(", keptSetting: 1, setting: 1"))?)
        .await?;
    settles(&graph).await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Running);
    Ok(())
}

// The stop names the component and not the object, and the user gets an internal error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p9_a_stop_during_an_exchange_is_carried_out() -> Result<()> {
    let other =
        "sources: {orders: {kind: test.source/scripted, config: {setting: 1}, ports: {out: {buffer: 2}}}}";
    for time in 0..TRIES * 10 {
        let graph = graph().await?;
        let core = graph.core();
        core.apply(put(other)?).await?;
        a_moment(time).await;
        core.stop_component("orders").await?;
        graph.settled().await?;
        assert_eq!(state(&graph, "orders").await?, LifecycleState::Stopped);
    }
    Ok(())
}

// The new `orders` waits for the name, as it does in the same request as the removal.
#[tokio::test]
async fn t3_a_later_change_adds_a_component_again_whose_removal_is_kept() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let no = Error::permanent("no");
    graph.script("orders").fail_next(Hook::Stop, no);
    core.apply(without("orders")).await?;
    graph.settled().await?;
    core.apply(put(&format!("sources:{ORDERS}"))?).await?;
    core.retry_component("orders").await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "orders").await?, LifecycleState::Running);
    Ok(())
}

// The first start of `big-orders` fails, and its sender leaves while the user starts it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p5_a_start_while_the_sender_leaves_ends_in_blocked() -> Result<()> {
    for time in 0..TRIES {
        let graph = graph().await?;
        let core = graph.core();
        core.apply(without("big-orders")).await?;
        graph.settled().await?;
        let no = Error::permanent("no");
        graph.script("big-orders").fail_next(Hook::Start, no);
        core.apply(put(&big_orders(""))?).await?;
        core.apply(without("orders")).await?;
        a_moment(time).await;
        // The state that it meets can refuse it.
        let _ = core.start_component("big-orders").await;
        graph.settled().await?;
        let state = state(&graph, "big-orders").await?;
        assert_ne!(state, LifecycleState::Running);
    }
    Ok(())
}

fn holds(graph: &Graph, lines: &[Line]) {
    if let Err(failed) = crate::one_script(graph, 0, lines) {
        let Finding { rule, read } = failed.finding;
        panic!("line {}: {rule}: {read}\n{}", failed.lines, failed.text);
    }
}

// The kit was wrong: a removal whose `stop` failed for good is in the graph still.
#[test]
fn p8_p9_a_request_finds_a_component_whose_removal_is_kept() {
    let dashboard = 7;
    let requests = [Line::Stop, Line::Start, Line::Retry].map(|of| of(dashboard));
    for request in requests {
        let lines = [
            Line::Fail(dashboard, Hook::Stop, Fails::ForGood),
            Line::Change(vec![(dashboard, Edit::Remove)]),
            Line::Rest,
            request,
            Line::Rest,
        ];
        holds(&BUILDING_COMFORT, &lines);
    }
}

// Another `dashboard` waits for the name, and `console-log` leaves and comes back meanwhile.
#[test]
fn t3_p13_a_component_waits_for_its_own_name_only() {
    let (dashboard, console) = (7, 8);
    let lines = [
        Line::Fail(dashboard, Hook::Stop, Fails::ForGood),
        Line::Change(vec![(dashboard, Edit::Remove)]),
        Line::Rest,
        Line::Change(vec![(dashboard, Edit::Add)]),
        Line::Change(vec![(console, Edit::Remove)]),
        Line::Change(vec![(console, Edit::Add)]),
        Line::Rest,
    ];
    holds(&BUILDING_COMFORT, &lines);
}
