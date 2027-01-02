// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph with a log: every step goes to the store in one line (L1), the graph is only so
//! many steps ahead of it (L2), and whoever has to wait for the store goes on as if it had
//! asked later. `disk` is the script of the store.

use std::{
    future::Future,
    sync::{
        atomic::{
            AtomicBool, AtomicUsize,
            Ordering::{self, SeqCst},
        },
        Arc, Mutex,
    },
    task::Poll,
};

use async_trait::async_trait;
use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_core_types::interface::{
    GraphLog, GraphLogError, GraphLogStore, GraphWrite, IndexSet, LogPart, StorageDurability,
};
use drasi_graph_runner::{
    Command, ComponentFlow, ComponentPlan, ComponentPorts, Doing, EndedBy, Input, LineNow,
    LogOptions, Options, RunnerError, Start, StartedBy, Switch,
};
use drasi_scripted_components::{
    Keep, Script, ScriptedModel, ScriptedReaction, ScriptedSource, ScriptedStateStore, Scripts,
};
use futures_util::{poll, FutureExt};
use serde_json::json;
use tokio::task::JoinHandle;

use crate::{
    host::{id, orders, quiet, Host, BEGIN},
    loads_logged::has_nothing,
    observed::replays,
    one_write::kept,
    watch::Seen,
};

/// The log of the graph, and each write that was given to it.
pub struct Written {
    pub log: Arc<dyn GraphLog>,
    pub writes: Mutex<Vec<GraphWrite>>,
    /// The writes that somebody waited for until the store had them.
    pub asked: Mutex<Vec<u64>>,
    /// Each sync begins late, so it is for the writes that were given meanwhile too.
    pub syncs_late: AtomicBool,
}

#[async_trait]
impl GraphLog for Written {
    fn durability(&self) -> StorageDurability {
        self.log.durability()
    }

    fn stored_through(&self) -> u64 {
        self.log.stored_through()
    }

    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        self.asked.lock_recover().push(number);
        let stored = self.log.stored(number).await?;
        if !self.syncs_late.load(SeqCst) {
            return Ok(stored);
        }
        let last = self.writes.lock_recover().last().map(|write| write.number);
        self.log.stored(last.unwrap_or(number)).await
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
        self.writes.lock_recover().push(write.clone());
        self.log.write(write).await
    }

    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError> {
        self.log.get(part, key).await
    }

    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, GraphLogError> {
        self.log.scan(part, prefix, after, limit).await
    }

    async fn indexes(
        &self,
        component: &drasi_core::ComponentId,
    ) -> Result<IndexSet, GraphLogError> {
        self.log.indexes(component).await
    }

    async fn close(&self) -> Result<(), GraphLogError> {
        self.log.close().await
    }
}

/// A graph with a log.
pub struct Logged {
    pub host: Host,
    pub disk: Script,
    pub written: Arc<Written>,
    store: ScriptedStateStore,
}

impl Logged {
    pub async fn new(steps_behind: usize) -> Self {
        Self::with(steps_behind, Options::default()).await
    }

    pub async fn with(steps_behind: usize, options: Options) -> Self {
        let options = Options {
            graph_time: Some(BEGIN),
            ..options
        };
        Self::beginning(steps_behind, options).await
    }

    pub async fn beginning(steps_behind: usize, options: Options) -> Self {
        let disk = Scripts::new().script("disk");
        let store = ScriptedStateStore::new(&disk);
        let written = Arc::new(Written {
            log: store.open_log("shop").await.expect("a log"),
            writes: Mutex::default(),
            asked: Mutex::default(),
            syncs_late: AtomicBool::default(),
        });
        let log = LogOptions {
            log: written.clone(),
            steps_behind,
        };
        let host = Host::logged(options, log).await;
        Self {
            host,
            disk,
            written,
            store,
        }
    }

    /// The process ends here, and the next one opens the log. It has what a crash leaves.
    pub async fn opens_again(&self) -> Arc<dyn GraphLog> {
        self.disk.restart();
        self.store.open_log("shop").await.expect("a log")
    }

    /// The writes from now on are those to this log.
    pub fn follows_the_log(&mut self, log: Arc<dyn GraphLog>) {
        self.written = Arc::new(Written {
            log,
            writes: Mutex::default(),
            asked: Mutex::default(),
            syncs_late: AtomicBool::default(),
        });
    }

    /// `orders`, which feeds `big-orders`, which feeds `email`: all Running, and the store has
    /// everything.
    pub async fn line(steps_behind: usize) -> Self {
        Self::line_with(steps_behind, Options::default()).await
    }

    pub async fn line_with(steps_behind: usize, options: Options) -> Self {
        let mut graph = Self::with(steps_behind, options).await;
        graph.source("orders", 100).await;
        graph.reads::<ScriptedModel>("big-orders", "orders").await;
        graph.reads::<ScriptedReaction>("email", "big-orders").await;
        graph
    }

    pub async fn source(&mut self, name: &str, buffer: usize) {
        self.is_stored().await;
        self.host.add::<ScriptedSource>(name, buffer);
        self.begins(name).await;
    }

    pub async fn reads<C: Component>(&mut self, name: &str, sender: &str) {
        self.is_stored().await;
        self.host.add::<C>(name, 100);
        self.is_stored().await;
        self.host.connect(name, sender);
        self.begins(name).await;
    }

    pub async fn begins(&mut self, name: &str) {
        self.is_stored().await;
        self.host.build(name, false);
        self.is_stored().await;
        self.host.start(name).await;
        self.is_stored().await;
    }

    /// The graph has done its work, and the store has all of it.
    pub async fn is_stored(&self) {
        self.host.runner.idle().await.expect("idle");
    }

    pub fn now(&self) -> LineNow {
        let now = self.host.runner.line().expect("the runner works");
        now.expect("a logged graph")
    }

    /// The sender pushes this order in a task: its push ends when the store has it (L3).
    pub fn push_beside(
        &self,
        sender: &str,
        order: &'static str,
    ) -> JoinHandle<Result<(), PushError>> {
        let script = self.host.script(sender);
        tokio::spawn(async move { script.push("out", orders([order])).await })
    }

    /// `orders` pushes these at the same time, each in a task, in this order.
    pub fn pushes_beside<const N: usize>(&self, ids: [&'static str; N]) -> JoinHandle<()> {
        let pushes = ids.map(|id| self.push_beside("orders", id));
        tokio::spawn(async move {
            for push in pushes {
                push.await.expect("no panic").expect("a push");
            }
        })
    }

    /// The numbers of the writes, and which of these texts are in each of them.
    fn texts<'a>(&self, texts: &[&'a str]) -> Vec<(u64, Vec<&'a str>)> {
        let writes = self.written.writes.lock_recover();
        let writes = writes.iter().map(|write| {
            let bytes = format!("{:?}", write.changes);
            let is_in = |text: &&&str| {
                let text = format!("{:?}", text.as_bytes());
                bytes.contains(text.trim_matches(['[', ']']))
            };
            (write.number, texts.iter().filter(is_in).copied().collect())
        });
        writes.collect()
    }

    /// Everything that a host can see of the flow of these.
    pub fn seen(&self, names: &[&str]) -> Vec<(ComponentFlow, ComponentPorts)> {
        let ports = |name| self.host.runner.ports_of(&id(name)).expect("the ports");
        let seen = names
            .iter()
            .map(|name| (self.host.flow_of(name), ports(name)));
        seen.collect()
    }
}

/// Whether this waits. It is asked once.
pub async fn waits<T>(call: &mut (impl Future<Output = T> + Unpin)) -> bool {
    matches!(poll!(call), Poll::Pending)
}

fn is_the_failed_store<T: std::fmt::Debug>(answer: &Result<T, RunnerError>) {
    let is_it = matches!(answer, Err(RunnerError::StoreFailed(cause))
        if cause.to_string().contains("lets this write fail"));
    assert!(is_it, "{answer:?}");
}

// ---- One line

#[tokio::test(start_paused = true)]
async fn l1_a_step_is_one_write_with_its_number() {
    let graph = Logged::line(5).await;
    let before = graph.disk.writes();
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    // The push of `orders`, and the steps of `big-orders` and of `email`.
    assert_eq!(graph.disk.writes(), before + 3);
    let writes = graph.texts(&[]);
    let numbers: Vec<_> = writes.iter().map(|(number, _)| *number).collect();
    assert_eq!(numbers, (1..=before + 3).collect::<Vec<_>>());
    let writes = graph.written.writes.lock_recover();
    assert!(writes.iter().all(|write| write.session.is_none()));
    assert!(writes.iter().all(|write| !write.changes.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn l1_the_steps_of_two_senders_reach_the_store_in_the_order_in_which_they_happened() {
    let mut graph = Logged::new(8).await;
    graph.source("orders", 100).await;
    graph.source("returns", 100).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    graph.reads::<ScriptedReaction>("audit", "returns").await;
    // The buffers keep what the readers have not processed.
    let steps = ["email", "audit"].map(|name| graph.host.script(name).hold_step());
    let held = graph.disk.hold_write();
    let begin = graph.texts(&[]).len();
    let texts = ["order-1", "back-1", "back-2", "order-2", "back-3"];
    // Each has its place on the line, and waits for the store there.
    let pushes = texts.map(|text| match text.starts_with("order") {
        true => graph.push_beside("orders", text),
        false => graph.push_beside("returns", text),
    });
    quiet().await;
    // The steps of the readers come after these on the line.
    held.release();
    for step in &steps {
        step.release();
    }
    for push in pushes {
        push.await.expect("no panic").expect("a push");
    }
    graph.is_stored().await;
    let writes = graph.texts(&texts).into_iter().skip(begin);
    let of_each: Vec<_> = writes.take(texts.len()).map(|(_, texts)| texts).collect();
    assert_eq!(of_each, texts.map(|text| vec![text]));
}

#[tokio::test(start_paused = true)]
async fn l1_a_write_stays_on_the_line_until_the_store_says_that_it_is_stored() {
    let graph = Logged::line(2).await;
    let held = graph.disk.hold_stored();
    let pushes = graph.pushes_beside(["o1", "o2", "o3"]);
    held.entered().await.expect("asked");
    let applied = graph.disk.writes();
    quiet().await;
    // The log has applied the write, and the graph does not count on it.
    assert_eq!(graph.disk.writes(), applied);
    assert_eq!(graph.now().not_stored, 2);
    assert!(!pushes.is_finished());
    held.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2", "o3"]);
}

#[tokio::test(start_paused = true)]
async fn l1_a_runner_that_closes_gives_the_store_all_of_its_line() {
    let graph = Logged::line(5).await;
    let held = graph.disk.hold_write();
    let push = graph.pushes_beside(["o1"]);
    quiet().await;
    let steps = graph.now().not_stored as u64;
    let before = graph.disk.writes();
    let runner = graph.host.runner.clone();
    let mut closes = Box::pin(runner.close());
    assert!(waits(&mut closes).await);
    held.release();
    closes.await;
    assert_eq!(graph.disk.writes(), before + steps);
    push.await.expect("pushed");
}

#[tokio::test(start_paused = true)]
async fn m1_a_memory_graph_makes_no_write() {
    let host = Host::line().await;
    host.push("o1").await.expect("a push");
    quiet().await;
    assert_eq!(host.runner.line().expect("it works"), None);
    assert_eq!(host.received("email"), ["o1"]);
    // The helper is the call itself: it is done at the first poll.
    let call = host.runner.with_room((), |runner, ()| {
        runner.command(&id("orders"), Command::Stop)
    });
    call.now_or_never().expect("it does not wait").expect("off");
}

// ---- How far ahead

#[tokio::test(start_paused = true)]
async fn l2_the_graph_is_never_further_ahead_than_steps_behind() {
    let graph = Logged::line(2).await;
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2", "o3", "o4"]);
    held.entered().await.expect("a write");
    quiet().await;
    let now = graph.now();
    assert_eq!((now.steps_behind, now.not_stored), (2, 2));
    assert!(!now.waiting.is_empty(), "{now:?}");
    assert!(!now.call_waits);
    assert!(!pushes.is_finished());
    // One write goes on, and the next one is held: one more step happens, and no second.
    let next = graph.disk.hold_write();
    held.release();
    next.entered().await.expect("the next write");
    quiet().await;
    assert_eq!(graph.now().not_stored, 2);
    next.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    // Two of them waited for room together, and either can be the first to get it.
    let mut received = graph.host.received("email");
    assert_eq!(received[..2], ["o1", "o2"]);
    received.sort();
    assert_eq!(received, ["o1", "o2", "o3", "o4"]);
    let now = graph.now();
    assert_eq!((now.not_stored, now.waiting), (0, vec![]));
}

#[tokio::test(start_paused = true)]
async fn l2_at_zero_no_second_step_happens_before_the_first_is_stored() {
    let graph = Logged::line(0).await;
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2"]);
    held.entered().await.expect("the push");
    quiet().await;
    // The push is one half of a step. Neither the next push nor the reader goes on.
    assert_eq!(graph.now().not_stored, 1);
    assert_eq!(graph.host.received("big-orders"), Vec::<String>::new());
    assert!(!pushes.is_finished());
    held.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
}

#[tokio::test(start_paused = true)]
async fn l2_a_drain_and_a_stop_go_on_when_the_store_does() {
    let mut graph = Logged::line(0).await;
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1"]);
    held.entered().await.expect("the push");
    let runner = graph.host.runner.clone();
    let big_orders = id("big-orders");
    let mut stops =
        Box::pin(runner.with_room((), |runner, ()| runner.stops(&big_orders, StopMode::Drain)));
    assert!(waits(&mut stops).await);
    held.release();
    stops.await.expect("a stop");
    pushes.await.expect("pushed");
    graph.host.gets_back("big-orders").await;
    assert_eq!(
        graph.host.ended_by("big-orders"),
        EndedBy::Stop(StopMode::Drain)
    );
    graph.is_stored().await;
    // A12: the drain did what was sent before it.
    assert_eq!(graph.host.received("email"), ["o1"]);
}

#[tokio::test(start_paused = true)]
async fn l6_a_push_that_would_drop_a_record_that_is_not_stored_waits() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 1).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    let step = graph.host.script("email").hold_step();
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2"]);
    held.entered().await.expect("the push");
    quiet().await;
    // There is room for four more steps, and the buffer has the one record that is not stored.
    assert_eq!(graph.now().not_stored, 1);
    // L3: `email` waits for the same record.
    assert_eq!(graph.now().waiting, [id("orders"), id("email")]);
    assert!(!pushes.is_finished());
    held.release();
    pushes.await.expect("pushed");
    step.release();
}

// ---- The calls of the controller

#[tokio::test(start_paused = true)]
async fn l2_a_call_that_has_to_wait_changes_nothing() {
    let names = ["orders", "big-orders", "email", "idle"];
    for steps_behind in [0, 1] {
        let mut graph = Logged::line(steps_behind).await;
        graph.source("idle", 100).await;
        graph
            .host
            .runner
            .stops(&id("idle"), StopMode::Abort)
            .expect("a stop");
        graph.host.gets_back("idle").await;
        graph.is_stored().await;
        let object = graph.host.staged("idle");
        let idle = graph.host.take_object("idle");
        let held = graph.disk.hold_write();
        let push = graph.pushes_beside(["o1"]);
        held.entered().await.expect("the push");
        quiet().await;
        let before = graph.seen(&names);
        let runner = &graph.host.runner;
        let input = graph.host.input("email", "big-orders");
        let add = |name: &str| {
            let change = |plan: &mut drasi_graph_runner::ComponentPlan| plan.start = Start::Empty;
            Host::plan::<ScriptedSource>(name, 1, &json!({}), change)
        };
        let number = graph.host.numbers["idle"];
        let refused = [
            runner.add(add("new")),
            runner.replan(add("idle")),
            runner.connect(&input),
            runner.disconnect(&input),
            runner.sender_is_back(&input, &input),
            runner.remove(&id("idle")),
            runner
                .built(&id("idle"), object, false, None)
                .map(drop)
                .map_err(|it| it.error),
            runner.runs(idle, StartedBy::Person).map_err(|it| it.error),
            runner.stops(&id("orders"), StopMode::Drain),
            runner.pauses(&id("orders")),
            runner.rests(&id("idle")),
            runner.object_gone(&id("idle"), number),
            runner.object_gone_data_stays(&id("idle"), number),
            runner.leaves(&id("idle")),
            runner.command(&id("orders"), Command::Stop),
        ];
        for (n, answer) in refused.into_iter().enumerate() {
            let waits = matches!(answer, Err(RunnerError::WaitsForTheStore));
            assert!(waits, "call {n}: {answer:?}");
        }
        assert_eq!(graph.seen(&names), before);
        assert!(graph.now().call_waits);
        assert!(matches!(
            runner.flow_of(&id("new")),
            Err(RunnerError::UnknownComponent(_))
        ));
        held.release();
        push.await.expect("pushed");
        graph.is_stored().await;
        assert!(!graph.now().call_waits);
        graph.host.no_event().await;
        assert_eq!(graph.host.received("email"), ["o1"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a14_a_command_and_a_change_of_size_go_through_the_line() {
    let graph = Logged::line(1).await;
    let outputs = graph.host.script("orders").outputs().await.expect("a run");
    let port = outputs.port("out").expect("a port");
    let before = graph.disk.writes();
    let held = graph.disk.hold_write();
    let runner = &graph.host.runner;
    runner.command(&id("email"), Command::Stop).expect("off");
    held.entered().await.expect("the command");
    let mut resize = Box::pin(port.resize(7));
    let now = poll!(&mut resize);
    assert!(now.is_pending(), "{now:?}");
    let size = |graph: &Logged| graph.seen(&["orders"])[0].1.outputs[0].size;
    assert_eq!(size(&graph), 100);
    assert_eq!(graph.now().waiting, [id("orders")]);
    held.release();
    resize.await.expect("a size");
    assert_eq!(size(&graph), 7);
    graph.is_stored().await;
    assert_eq!(graph.disk.writes(), before + 2);
}

/// P5: it comes after what the graph is doing, and it is no write.
#[tokio::test(start_paused = true)]
async fn p5_l2_a_component_begins_to_leave_when_the_store_has_what_came_before() {
    let mut graph = Logged::new(0).await;
    graph.source("left", 100).await;
    graph.source("right", 100).await;
    let inputs = json!({"inputs": ["l", "r"]});
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    graph
        .host
        .add_with::<ScriptedModel>("joined", 100, inputs, empty);
    for (port, sender) in [("l", "left"), ("r", "right")] {
        graph.is_stored().await;
        graph.host.connect_to("joined", port, sender);
    }
    graph.begins("joined").await;
    graph.host.stop("left").await;
    graph.is_stored().await;
    let writes = |graph: &Logged| graph.written.writes.lock_recover().len();
    let before = writes(&graph);
    let held = graph.disk.hold_write();
    let push = graph.push_beside("right", "1");
    held.entered().await.expect("the push");
    let leaves = graph.host.runner.begins_to_leave(&id("left"));
    leaves.expect("it leaves");
    held.release();
    push.await.expect("no panic").expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("joined"), ["1"]);
    assert_eq!(writes(&graph) - before, 2, "the push and the step");
    replays(&mut graph.host, &["left", "right", "joined"]);
}

/// Two callers meet one free place. One takes it between the wait of the other and its call:
/// that one only makes its call once more, and it has its object.
#[tokio::test(start_paused = true)]
// The refusal of a start has the object, as in the runner.
#[allow(clippy::result_large_err)]
async fn l2_two_callers_with_one_free_place_both_get_their_call_done() {
    let mut graph = Logged::new(1).await;
    graph.source("orders", 1).await;
    for name in ["left", "right"] {
        graph.is_stored().await;
        graph.host.add::<ScriptedSource>(name, 1);
        graph.host.build(name, false);
    }
    graph.is_stored().await;
    let [left, right] = ["left", "right"].map(|name| graph.host.take_object(name));
    let held = graph.disk.hold_write();
    // It has the last room.
    let push = graph.pushes_beside(["o1"]);
    held.entered().await.expect("the push");
    let runner = graph.host.runner.clone();
    let mut answers = Vec::new();
    let mut other = Some(right);
    let mut runs = Box::pin(runner.with_room(left, |runner, left| {
        if answers.len() == 1 {
            // It has waited, and there is room. The other caller is a moment faster.
            let right = other.take().expect("asked once");
            runner
                .runs(right, StartedBy::Person)
                .expect("the free place");
        }
        let runs = runner.runs(left, StartedBy::Person);
        answers.push(
            runs.as_ref()
                .map_err(|refused| refused.error.to_string())
                .copied(),
        );
        runs
    }));
    assert!(waits(&mut runs).await);
    held.release();
    runs.await.expect("it runs");
    push.await.expect("pushed");
    graph.is_stored().await;
    let waits = RunnerError::WaitsForTheStore.to_string();
    assert_eq!(answers, [Err(waits.clone()), Err(waits), Ok(())]);
    for name in ["left", "right"] {
        assert_eq!(graph.host.flow_of(name).doing, Doing::Processes);
    }
}

/// A start is the switch and the beginning: two writes. At zero the second waits for the
/// first, and nothing comes between them.
#[tokio::test(start_paused = true)]
async fn l2_what_needs_two_writes_is_done_before_any_other_call_or_step() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 100).await;
    graph.source("returns", 100).await;
    graph.is_stored().await;
    graph.host.add::<ScriptedReaction>("email", 1);
    graph.is_stored().await;
    graph.host.connect("email", "orders");
    graph.is_stored().await;
    graph.host.build("email", false);
    graph.is_stored().await;
    let (one, two) = (graph.disk.hold_write(), graph.disk.hold_write());
    let before = graph.disk.writes();
    graph.host.start_now("email").await;
    one.entered().await.expect("the first write");
    let runner = graph.host.runner.clone();
    let returns = id("returns");
    let mut command =
        Box::pin(runner.with_room((), |runner, ()| runner.command(&returns, Command::Stop)));
    let push = graph.pushes_beside(["o1"]);
    quiet().await;
    assert!(waits(&mut command).await);
    one.release();
    two.entered().await.expect("the second write");
    quiet().await;
    // The second write is of the start too: neither the push nor the command has happened.
    assert!(waits(&mut command).await && !push.is_finished());
    let sent = |graph: &Logged| graph.seen(&["orders"])[0].1.outputs[0].sent;
    assert_eq!(sent(&graph), 0);
    assert_eq!(graph.host.flow_of("returns").switch, Switch::On);
    two.release();
    command.await.expect("off");
    push.await.expect("pushed");
    graph.is_stored().await;
    // B1: the reader had its place before the push.
    assert_eq!(graph.host.received("email"), ["o1"]);
    // The start, the push, the step and the command.
    assert_eq!(graph.disk.writes(), before + 5);
}

// ---- LG2, LG3: other inputs for a reader that has run

/// The object of `big-orders` is gone, or is still there, and the graph has its data. So its
/// inputs stay until that data is erased.
#[tokio::test(start_paused = true)]
async fn lg2_lg3_a_reader_that_has_run_is_erased_before_its_inputs_change() {
    for (steps_behind, has_an_object) in [0, 1, 3].map(|n| [(n, false), (n, true)]).concat() {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 100).await;
        graph.source("returns", 100).await;
        let ports = json!({"inputs": ["orders", "returns"]});
        graph
            .host
            .add_with::<ScriptedModel>("big-orders", 100, ports, |plan| plan.start = Start::Empty);
        graph.is_stored().await;
        graph.host.connect_to("big-orders", "orders", "orders");
        graph.host.script("big-orders").keep(Keep::Count);
        graph.begins("big-orders").await;
        graph.reads::<ScriptedReaction>("email", "big-orders").await;
        for order in ["o1", "o2"] {
            graph.host.push(order).await.expect("a push");
        }
        graph.is_stored().await;
        let log = graph.written.log.clone();
        assert_eq!(kept(&*log, "big-orders").await.count, Some(2));
        assert_eq!(graph.host.times_ready("email").await, 1);

        graph.host.stop("big-orders").await;
        graph.is_stored().await;
        if !has_an_object {
            graph.host.object_gone("big-orders").expect("it is gone");
            graph.is_stored().await;
        }
        let input = |port: &str| Input {
            in_port: port.to_owned(),
            ..graph.host.input("big-orders", port)
        };
        let (old, new) = (input("orders"), input("returns"));
        let runner = graph.host.runner.clone();
        let before = (graph.disk.writes(), graph.seen(&["big-orders", "email"]));
        for (refused, of) in [
            (runner.disconnect(&old), &old),
            (runner.connect(&new), &new),
        ] {
            let is_it = matches!(&refused, Err(RunnerError::ReaderHasRun(input)) if input == of);
            assert!(is_it, "{refused:?}");
        }
        graph.is_stored().await;
        let after = (graph.disk.writes(), graph.seen(&["big-orders", "email"]));
        assert_eq!(after, before);
        assert_eq!(kept(&*log, "big-orders").await.count, Some(2));

        match has_an_object {
            true => graph.host.leaves("big-orders").await,
            false => graph.host.leaves_without_an_object("big-orders"),
        }
        graph.is_stored().await;
        has_nothing(&*log, "big-orders").await;
        runner.disconnect(&old).expect("it holds nothing");
        graph.is_stored().await;
        runner.connect(&new).expect("it holds nothing");
        graph.begins("big-orders").await;
        graph.host.push("o3").await.expect("a push");
        let returned = graph.push_beside("returns", "r1");
        returned.await.expect("no panic").expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("big-orders"), ["o1", "o2", "r1"]);
        assert_eq!(kept(&*log, "big-orders").await.count, Some(1));
        // B7: `email` began again with its sender, whose count begins at 1.
        assert_eq!(graph.host.times_ready("email").await, 2);
        let counts = graph.host.script("email").received();
        let counts: Vec<_> = counts.iter().map(|it| it.number("count")).collect();
        assert_eq!(counts, [Some(1.0), Some(2.0), Some(1.0)]);
        graph.host.no_event().await;
        let kinds = replays(
            &mut graph.host,
            &["orders", "returns", "big-orders", "email"],
        );
        assert!(kinds.contains("Restart"), "{kinds:?}");
    }
}

// ---- A store that fails

/// Every call gets the one error, every object goes back, and no component has failed.
// The refusal of a start has the object, as in the runner.
#[allow(clippy::result_large_err)]
pub async fn has_ended(graph: &mut Logged, running: &[&str]) {
    for name in running {
        graph.host.gets_back(name).await;
        assert_eq!(graph.host.ended_by(name), EndedBy::StoreFailed);
    }
    // No `Event::Failed` came, before or after the objects.
    graph.host.no_event().await;
    let runner = graph.host.runner.clone();
    let orders = id("orders");
    is_the_failed_store(&runner.flow_of(&orders));
    is_the_failed_store(&runner.ports_of(&orders));
    is_the_failed_store(&runner.command(&orders, Command::Stop));
    is_the_failed_store(&runner.rests(&orders));
    is_the_failed_store(&runner.line());
    is_the_failed_store(&runner.idle().await);
    let object = graph.host.take_object("orders");
    let runs = runner.with_room(object, |runner, object| {
        runner.runs(object, StartedBy::Person)
    });
    // The object is not lost.
    let refused = runs.await.expect_err("a failed store");
    is_the_failed_store(&Err::<(), _>(refused.error));
    assert_eq!(refused.object.component(), &orders);
    runner.close().await;
}

#[tokio::test(start_paused = true)]
async fn l1_a_write_that_fails_ends_the_graph_and_fails_no_component() {
    for steps_behind in [0, 1, 4] {
        let mut graph = Logged::line(steps_behind).await;
        let held = graph.disk.hold_write();
        graph.disk.fail_write(1);
        let ids = ["o1", "o2", "o3", "o4", "o5", "o6"];
        let pushes = ids.map(|id| graph.push_beside("orders", id));
        held.entered().await.expect("the push");
        quiet().await;
        let runner = graph.host.runner.clone();
        let email = id("email");
        let mut waiting =
            Box::pin(runner.with_room((), |runner, ()| runner.stops(&email, StopMode::Drain)));
        let waited = waits(&mut waiting).await;
        let before = graph.disk.writes();
        held.release();
        if waited {
            is_the_failed_store(&waiting.await);
        }
        has_ended(&mut graph, &["orders", "big-orders", "email"]).await;
        assert_eq!(graph.disk.writes(), before);
        // L3: every push hears of it: the one that has the write, those whose writes come after
        // it, and those that had no room.
        for push in pushes {
            let answer = push.await.expect("no panic");
            let is_it = matches!(&answer, Err(PushError::Store(cause))
                if cause.to_string().contains("lets this write fail"));
            assert!(is_it, "{answer:?}");
        }
    }
}

/// Who waits for the end of the store sleeps through every write that the store has, and hears its
/// failure once. The end of the runner ends the wait too, and a memory graph never says so.
#[tokio::test(start_paused = true)]
async fn l4_the_runner_says_once_that_its_store_has_failed() {
    for fails in [true, false] {
        let graph = Logged::line(1).await;
        let runner = graph.host.runner.clone();
        let wakes = Arc::new(AtomicUsize::new(0));
        let (counts, waits) = (wakes.clone(), runner.clone());
        let hears = tokio::spawn(async move {
            let mut end = Box::pin(waits.store_has_failed());
            std::future::poll_fn(|context| {
                counts.fetch_add(1, Ordering::SeqCst);
                end.as_mut().poll(context)
            })
            .await
        });
        for id in ["o1", "o2", "o3"] {
            let push = graph.push_beside("orders", id);
            push.await.expect("no panic").expect("the store has it");
        }
        graph.is_stored().await;
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        if fails {
            graph.disk.fail_write(1);
            let push = graph.push_beside("orders", "o4");
            push.await.expect("no panic").expect_err("a failed store");
            is_the_failed_store(&Err::<(), _>(hears.await.expect("no panic")));
            // Who asks later hears it at once, also when the runner is closed.
            is_the_failed_store(&runner.has_its_store());
            runner.close().await;
            is_the_failed_store(&Err::<(), _>(runner.store_has_failed().await));
            is_the_failed_store(&runner.line());
            is_the_failed_store(&runner.idle().await);
        } else {
            runner.close().await;
            let heard = hears.await.expect("no panic");
            assert!(matches!(heard, RunnerError::Closed), "{heard:?}");
        }
    }
    let host = Host::new();
    let mut never = Box::pin(host.runner.store_has_failed());
    assert!(waits(&mut never).await);
}

/// The store has the first half of a start, and fails at the second.
#[tokio::test(start_paused = true)]
async fn l1_a_store_that_fails_in_the_middle_of_a_call_leaves_no_half_to_see() {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 100).await;
    graph.host.add::<ScriptedReaction>("email", 1);
    graph.is_stored().await;
    graph.host.connect("email", "orders");
    graph.is_stored().await;
    graph.host.build("email", false);
    graph.is_stored().await;
    let before = graph.disk.writes();
    graph.disk.fail_write(2);
    graph.host.start_now("email").await;
    has_ended(&mut graph, &["orders", "email"]).await;
    assert_eq!(graph.disk.writes(), before + 1);
    assert_eq!(graph.host.received("email"), Vec::<String>::new());
}

// ---- The watcher

/// What waits for the store is asked again, and the watcher hears of it once: the same as in a
/// memory graph.
#[tokio::test(start_paused = true)]
async fn l2_a_call_that_is_asked_again_tells_the_watcher_each_moment_once() {
    let names = ["orders", "big-orders", "email"];
    let of_memory = {
        let seen = Arc::new(Seen::default());
        let mut host = Host::with(Options {
            graph_time: Some(BEGIN),
            watcher: Some(seen.clone()),
            ..Options::default()
        });
        host.source("orders", 100).await;
        host.model("big-orders", "orders", 100).await;
        host.reaction("email", "big-orders").await;
        host.pushes(["o1", "o2", "o3"]).await;
        quiet().await;
        names.map(|name| seen.of(name))
    };
    assert!(
        of_memory.iter().all(|told| told.len() >= 3),
        "{of_memory:?}"
    );
    for steps_behind in [0, 1] {
        let seen = Arc::new(Seen::default());
        let options = Options {
            watcher: Some(seen.clone()),
            ..Options::default()
        };
        let graph = Logged::line_with(steps_behind, options).await;
        let held = graph.disk.hold_write();
        let pushes = graph.pushes_beside(["o1", "o2", "o3"]);
        held.entered().await.expect("the push");
        quiet().await;
        assert!(!graph.now().waiting.is_empty());
        held.release();
        pushes.await.expect("pushed");
        graph.is_stored().await;
        assert_eq!(names.map(|name| seen.of(name)), of_memory);
    }
}
