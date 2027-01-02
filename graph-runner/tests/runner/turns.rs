// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! L2: each component has one turn when the store of a logged graph goes on, also a source that
//! pushes side by side. `disk` holds its answers here.

use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Failure};
use drasi_scripted_components::{Gate, Hook, ScriptedModel, ScriptedReaction};
use tokio::{sync::Semaphore, task::JoinHandle};

use crate::{
    edges::{answer, Push},
    host::{id, orders, quiet},
    logged::{waits, Logged},
};

/// `orders` pushes so many at the same time, each in a task, in the order of their numbers.
fn side_by_side(graph: &Logged, pushes: usize) -> Vec<Push> {
    let push = |number| {
        let script = graph.host.script("orders");
        let order = orders([&format!("o{number}")]);
        tokio::spawn(async move { script.push("out", order).await })
    };
    (0..pushes).map(push).collect()
}

fn numbers(pushes: impl IntoIterator<Item = usize>) -> Vec<String> {
    let pushes = pushes.into_iter();
    pushes.map(|number| format!("o{number}")).collect()
}

/// The author began this push and waits for other things: it waits at the line, and from here on
/// nobody polls it. The first poll finds only the outputs.
async fn is_left_at_the_line(push: &mut (impl Future<Output = Result<(), PushError>> + Unpin)) {
    for _ in 0..3 {
        assert!(waits(push).await);
    }
}

/// The store gives the answer that it was asked for, and holds the next one.
async fn one_answer(graph: &Logged, held: &mut Gate) {
    held.entered().await.expect("asked");
    let next = graph.disk.hold_stored();
    std::mem::replace(held, next).release();
    quiet().await;
}

/// `big-orders` is not slow, and a hundred pushes of `orders` leave it a turn. The store answers only
/// when `big-orders` can do no more, so the speed of the threads says nothing here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l2_a_source_that_pushes_side_by_side_leaves_its_reader_a_turn() {
    for steps_behind in [0, 10] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 1000).await;
        graph.reads::<ScriptedModel>("big-orders", "orders").await;
        let mut held = graph.disk.hold_stored();
        let pushes = side_by_side(&graph, 100);
        // The answer for the first push gives `big-orders` its first record.
        one_answer(&graph, &mut held).await;
        let mut sent = Vec::new();
        while graph.pushed() < 90 && sent.len() < 60 {
            let is_behind = big_orders_can_do_no_more(&graph).await;
            sent.push((graph.sent(), is_behind));
            one_answer(&graph, &mut held).await;
        }
        // At least at every third answer, unless it has no record.
        let has_a_turn = |answers: &[(u64, bool)]| {
            answers[3].0 > answers[0].0 || answers.iter().any(|(_, is_behind)| !is_behind)
        };
        assert!(sent.windows(4).all(has_a_turn), "{steps_behind}: {sent:?}");
        held.release();
        for push in pushes {
            answer(push).await.expect("a push");
        }
    }
}

/// Waits until its step has ended and was refused since the last answer of the store, or it has no
/// record. Returns whether it has one.
async fn big_orders_can_do_no_more(graph: &Logged) -> bool {
    let waits = async {
        loop {
            let sent = graph.sent();
            if sent == graph.pushed() {
                return false;
            }
            if graph.now().waiting.contains(&id("big-orders")) {
                return true;
            }
            quiet().await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(20), waits).await;
    waited.expect("`big-orders` has a step to end")
}

#[tokio::test(start_paused = true)]
async fn l2_pushes_that_wait_are_taken_in_their_order() {
    for steps_behind in [0, 10] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 1000).await;
        graph.reads::<ScriptedReaction>("email", "orders").await;
        let held = graph.disk.hold_stored();
        let pushes = side_by_side(&graph, 100);
        held.entered().await.expect("asked");
        quiet().await;
        held.release();
        for push in pushes {
            answer(push).await.expect("a push");
        }
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), numbers(0..100));
    }
}

/// The first one of those that wait is dropped, and one in the middle.
#[tokio::test(start_paused = true)]
async fn l2_a_push_that_is_dropped_holds_nobody() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 100).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    let held = graph.disk.hold_stored();
    let pushes = side_by_side(&graph, 6);
    held.entered().await.expect("asked");
    quiet().await;
    for dropped in [1, 3] {
        pushes[dropped].abort();
    }
    quiet().await;
    held.release();
    for (number, push) in pushes.into_iter().enumerate() {
        if ![1, 3].contains(&number) {
            answer(push).await.expect("a push");
        }
    }
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), numbers([0, 2, 4, 5]));
}

/// The author began a push and waits for other things: it is the first one that waits, and nobody
/// polls it. Those behind it go on, when nothing else happens in the graph and when `returns` writes
/// all the time.
#[tokio::test(start_paused = true)]
async fn l2_a_push_that_nobody_polls_holds_nobody() {
    for returns in [0, 50] {
        let mut graph = Logged::new(0).await;
        graph.source("orders", 100).await;
        graph.source("returns", 100).await;
        let script = graph.host.script("orders");
        let held = graph.disk.hold_stored();
        let first = graph.push_beside("orders", "first");
        held.entered().await.expect("asked");
        let mut left = Box::pin(script.push("out", orders(["left"])));
        is_left_at_the_line(&mut left).await;
        let others = graph.host.script("returns");
        let returns = tokio::spawn(async move {
            for _ in 0..returns {
                others.push("out", orders(["r"])).await.expect("a push");
            }
        });
        let behind = side_by_side(&graph, 3);
        quiet().await;
        held.release();
        answer(first).await.expect("a push");
        for push in behind {
            answer(push).await.expect("one behind it");
        }
        // One that comes now stands behind it too.
        let late = graph.push_beside("orders", "late");
        answer(late).await.expect("one behind it");
        left.await.expect("a push");
        returns.await.expect("no panic");
    }
}

/// S3: the push would drop the record that `email` works on, so it gives `email` its turn, and then
/// nobody polls it. The one behind it goes on.
#[tokio::test(start_paused = true)]
async fn l2_s3_a_push_that_has_given_its_turn_and_is_left_holds_nobody() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 1).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    let step = graph.host.script("email").hold_step();
    let script = graph.host.script("orders");
    let held = graph.disk.hold_stored();
    let first = graph.push_beside("orders", "first");
    held.entered().await.expect("asked");
    let mut left = Box::pin(script.push("out", orders(["left"])));
    is_left_at_the_line(&mut left).await;
    let behind = graph.push_beside("orders", "behind");
    quiet().await;
    held.release();
    answer(first).await.expect("a push");
    step.entered().await.expect("the step");
    assert!(waits(&mut left).await);
    answer(behind).await.expect("one behind it");
    left.await.expect("a push");
    step.release();
}

/// The same while `returns` never pauses. Each of its pushes goes before the one that was left, which
/// is so never the first for long enough to be passed over. The one behind it does not wait for the
/// end of `returns`.
#[tokio::test(start_paused = true)]
async fn l2_s3_a_push_that_is_left_after_its_turn_holds_nobody_while_others_push() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 1).await;
    graph.source("returns", 1000).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    let step = graph.host.script("email").hold_step();
    let script = graph.host.script("orders");
    let held = graph.disk.hold_stored();
    let first = graph.push_beside("orders", "first");
    held.entered().await.expect("asked");
    let mut left = Box::pin(script.push("out", orders(["left"])));
    is_left_at_the_line(&mut left).await;
    held.release();
    answer(first).await.expect("a push");
    step.entered().await.expect("the step");
    // It has its turn, and gives it to `email`.
    assert!(waits(&mut left).await);
    let returns = never_pauses(&graph, "returns", 300);
    let behind = graph.push_beside("orders", "behind");
    answer(behind).await.expect("one behind it");
    assert!(
        !returns.is_finished(),
        "it has waited for the end of `returns`"
    );
    left.await.expect("a push");
    returns.await.expect("no panic");
    step.release();
}

/// A program sends one order after the other, each after the answer to the one before, and never
/// pauses.
fn never_pauses(graph: &Logged, source: &str, pushes: usize) -> JoinHandle<()> {
    let script = graph.host.script(source);
    tokio::spawn(async move {
        for number in 0..pushes {
            let order = orders([&format!("o{number}")]);
            script.push("out", order).await.expect("a push");
        }
    })
}

/// The author has his next push as soon as the store has answered the last one. The readers stay
/// close behind him all the same: at 0 steps behind, with a buffer of 30, they get all 300 orders.
/// The store answers only when `big-orders` can do no more, so the speed of the threads says nothing
/// here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l2_readers_keep_up_with_a_source_that_never_pauses() {
    const ORDERS: usize = 300;
    let mut graph = Logged::new(0).await;
    graph.source("orders", 30).await;
    graph.reads::<ScriptedModel>("big-orders", "orders").await;
    graph.reads::<ScriptedReaction>("email", "big-orders").await;
    let mut held = graph.disk.hold_stored();
    let source = never_pauses(&graph, "orders", ORDERS);
    while graph.pushed() < ORDERS as u64 {
        one_answer(&graph, &mut held).await;
        big_orders_can_do_no_more(&graph).await;
        let (pushed, sent) = (graph.pushed(), graph.sent());
        assert!(pushed - sent < 5, "{sent} of {pushed}");
    }
    held.release();
    source.await.expect("no panic");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), numbers(0..ORDERS));
}

/// How the wait of a component ends before it has its place.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Stop(StopMode),
    SwitchOff,
    Pause,
    Close,
    StoreFails,
}

const OF_THE_CONTROLLER: [End; 4] = [
    End::Stop(StopMode::Drain),
    End::Stop(StopMode::Abort),
    End::SwitchOff,
    End::Pause,
];

/// A call that waits at the line like everybody else.
fn ends(graph: &Logged, name: &str, end: End) -> JoinHandle<()> {
    let (runner, name, disk) = (graph.host.runner.clone(), id(name), graph.disk.clone());
    tokio::spawn(async move {
        let ended = runner.with_room((), |runner, ()| match end {
            End::Stop(mode) => runner.stops(&name, mode),
            End::SwitchOff => runner.command(&name, Command::Stop),
            End::Pause => runner.pauses(&name),
            End::Close | End::StoreFails => Ok(()),
        });
        match end {
            End::Close => runner.close().await,
            End::StoreFails => disk.fail_write(1),
            _ => ended.await.expect("a call"),
        }
    })
}

async fn is_over(call: JoinHandle<()>) {
    let call = tokio::time::timeout(Duration::from_secs(10), call).await;
    call.expect("it ends").expect("no panic");
}

/// The step of `big-orders` comes to the line behind a call that cuts it or takes its record back, and
/// `returns` waits behind the step. An exchange begins with the pause, and a removal with the stop.
#[tokio::test(start_paused = true)]
async fn l2_a_step_that_is_cut_holds_nobody() {
    for end in OF_THE_CONTROLLER {
        let mut graph = Logged::new(0).await;
        graph.source("orders", 100).await;
        graph.source("returns", 100).await;
        graph.reads::<ScriptedModel>("big-orders", "orders").await;
        let step = graph.host.script("big-orders").hold_step();
        graph.host.push("o1").await.expect("a push");
        step.entered().await.expect("the step");
        let held = graph.disk.hold_stored();
        let first = graph.push_beside("returns", "r1");
        held.entered().await.expect("asked");
        let call = ends(&graph, "big-orders", end);
        quiet().await;
        step.release();
        quiet().await;
        let behind = graph.push_beside("returns", "r2");
        quiet().await;
        held.release();
        answer(first).await.expect("a push");
        is_over(call).await;
        answer(behind).await.expect("a push");
        if let End::Stop(mode) = end {
            graph.host.stops_now("big-orders", mode).await;
            graph.is_stored().await;
            graph.host.leaves("big-orders").await;
        }
        let late = graph.push_beside("returns", "r3");
        answer(late).await.expect("a push");
    }
}

/// Pushes of `orders` wait when it stops, or when the whole graph ends. Each of them ends with that,
/// also when nobody polls the first one, and `returns` goes on.
#[tokio::test(start_paused = true)]
async fn l3_each_push_that_waits_ends_with_its_source() {
    let all = OF_THE_CONTROLLER.into_iter();
    for end in all.chain([End::Close, End::StoreFails]) {
        for is_left in [false, true] {
            let mut graph = Logged::new(0).await;
            graph.source("orders", 100).await;
            graph.source("returns", 100).await;
            let script = graph.host.script("orders");
            let held = graph.disk.hold_stored();
            let first = graph.push_beside("orders", "first");
            held.entered().await.expect("asked");
            let mut left = Box::pin(script.push("out", orders(["left"])));
            if is_left {
                is_left_at_the_line(&mut left).await;
            }
            let pushes = side_by_side(&graph, 5);
            quiet().await;
            let call = ends(&graph, "orders", end);
            quiet().await;
            held.release();
            let what = format!("{end:?}, {is_left}");
            answer(first).await.expect("the store has it");
            is_over(call).await;
            for push in pushes {
                // The store has it, or it is refused.
                let ended = tokio::time::timeout(Duration::from_secs(10), push).await;
                assert!(ended.is_ok(), "{what}: one behind it");
            }
            if is_left {
                let ended = tokio::time::timeout(Duration::from_secs(10), left).await;
                assert!(ended.is_ok(), "{what}: the one that was left");
            }
            if OF_THE_CONTROLLER.contains(&end) {
                let late = graph.push_beside("returns", "r1");
                answer(late).await.expect("`returns` goes on");
            }
        }
    }
}

/// A reaction whose driver blocks its thread for a second.
#[derive(Settings)]
struct Blocks {}

static MAY_BLOCK: Semaphore = Semaphore::const_new(0);
static IS_BLOCKED: AtomicBool = AtomicBool::new(false);

#[component("example/blocks")]
impl Reaction for Blocks {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        MAY_BLOCK.acquire().await?.forget();
        IS_BLOCKED.store(true, SeqCst);
        std::thread::sleep(Duration::from_secs(1));
        IS_BLOCKED.store(false, SeqCst);
        std::future::pending().await
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

/// `run` of `email` blocks the thread on which its steps are polled, and `email` has the first turn.
/// The others go on, and so does a stop of `email`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l2_a_component_that_blocks_its_thread_holds_nobody() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 100).await;
    graph.source("returns", 100).await;
    graph.reads::<Blocks>("email", "returns").await;
    let held = graph.disk.hold_stored();
    let first = graph.push_beside("returns", "r1");
    held.entered().await.expect("asked");
    while !graph.now().waiting.contains(&id("email")) {
        quiet().await;
    }
    MAY_BLOCK.add_permits(1);
    while !IS_BLOCKED.load(SeqCst) {
        quiet().await;
    }
    held.release();
    answer(first).await.expect("a push");
    never_pauses(&graph, "orders", 10).await.expect("no panic");
    is_over(ends(&graph, "email", End::Stop(StopMode::Abort))).await;
    assert!(IS_BLOCKED.load(SeqCst), "the others have waited for it");
}

/// The failure of `returns` puts nothing onto the line. The graph follows it between two writes, and
/// the sixty pushes of `orders` that wait do not go before it.
#[tokio::test(start_paused = true)]
async fn l2_a_failure_waits_for_one_answer() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 100).await;
    graph.source("returns", 100).await;
    let mut held = graph.disk.hold_stored();
    let pushes = side_by_side(&graph, 60);
    held.entered().await.expect("asked");
    let script = graph.host.script("returns");
    script.fail_next(Hook::Run, Error::permanent("the log is gone"));
    quiet().await;
    one_answer(&graph, &mut held).await;
    let failure = tokio::time::timeout(Duration::from_secs(1), graph.host.failure("returns"));
    assert!(matches!(failure.await, Ok(Failure::Run(_))));
    held.release();
    for push in pushes {
        answer(push).await.expect("a push");
    }
}

/// A call of the controller is the first one that waits, and nobody polls it any more.
#[tokio::test(start_paused = true)]
async fn l2_a_call_that_does_not_come_holds_nobody() {
    for is_dropped in [false, true] {
        let mut graph = Logged::new(0).await;
        graph.source("orders", 100).await;
        graph.source("returns", 100).await;
        let (runner, orders) = (graph.host.runner.clone(), id("orders"));
        let held = graph.disk.hold_stored();
        let first = graph.push_beside("returns", "r1");
        held.entered().await.expect("asked");
        let call = runner.with_room((), |runner, ()| runner.command(&orders, Command::Stop));
        let mut call = Some(Box::pin(call));
        assert!(waits(call.as_mut().expect("a call")).await);
        let behind = graph.push_beside("returns", "r2");
        quiet().await;
        if is_dropped {
            call = None;
        }
        held.release();
        answer(first).await.expect("a push");
        answer(behind).await.expect("a push");
        if let Some(call) = call {
            call.await.expect("a call");
        }
    }
}
