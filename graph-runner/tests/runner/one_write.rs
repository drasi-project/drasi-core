// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! In a logged graph one step of a component is one write (C6, L1): its state, its index, its
//! notices, its position and what it sent reach the store together or not at all, in the order
//! in which the steps happened. `big-orders` is a [`Stock`], and `disk` is the script of the
//! store.

use std::{sync::Arc, time::Duration};

use drasi_contracts::{contract::prelude::*, definition::TransformEntry, sync::MutexExt};
use drasi_core_types::{
    interface::{GraphLog, GraphWrite, LogChange, LogPart},
    models::ElementReference,
};
use drasi_graph_runner::{
    ComponentPlan, ComponentWatcher, EndedBy, Failure, MemoryState, Moment, Options, RunnerError,
    Start, StepOutcome, StoreCall, Watched, Watcher,
};
use drasi_scripted_components::ScriptedReaction;
use ordered_float::OrderedFloat;
use serde_json::json;

use crate::{
    host::{id, orders, quiet, Host, BEGIN},
    index::{index_store, Hold, Store},
    logged::{has_ended, Logged},
    watch::Seen,
};

const HOUR: Duration = Duration::from_secs(3600);

thread_local! {
    /// The end of the next step of a [`Stock`] waits here when the test has set it. A test and
    /// its graph have one thread.
    static END: Arc<Hold> = Arc::default();
}

pub fn end() -> Arc<Hold> {
    END.with(Clone::clone)
}

/// Counts the orders in its state and in its index, asks for a notice for each, and sends each
/// order with the two counts. It reads both after it wrote them. The notices go on as they are.
pub struct Stock {
    index: IndexHandle,
}

#[derive(Settings)]
pub struct NoSettings {}

#[component("example/stock")]
impl ContinuousModel for Stock {
    type Settings = NoSettings;

    fn build(_: NoSettings, build: &Build) -> Result<Self> {
        Ok(Self {
            index: build.index()?,
        })
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        ports.output("out");
        ports.needs(Need::IndexStore);
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.is_notice() {
            step.push("out", record.changes().to_vec())?;
            return Ok(());
        }
        let value = OrderedFloat(1.0);
        let results = &self.index.results;
        let mut counted = Changes::new();
        for change in record.changes() {
            results.increment_value_count(0, value, 1).await?;
            let count: i64 = step.state().get("count").await?.unwrap_or(0);
            step.state().put("count", count + 1).await?;
            let count: Option<i64> = step.state().get("count").await?;
            // A read that fails is its own business.
            let indexed = results.get_value_count(0, value).await.unwrap_or(-1);
            step.notify_at("due", change.id(), BEGIN + HOUR).await?;
            let order = Node::new("Order", change.id());
            let order = order.set("count", count).set("indexed", indexed as i64);
            counted.push(Change::insert(order));
        }
        step.push("out", counted)?;
        let first = record.changes()[0].id();
        if first == "ignores a change that failed" {
            let element = ElementReference::new("a", "b");
            let _ = self.index.elements.delete_element(&element).await;
        }
        end().pass().await;
        match first {
            "bad" => Err(Error::permanent("a bad order")),
            _ => Ok(()),
        }
    }
}

/// What the store has of one component.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub count: Option<i64>,
    pub indexed: isize,
    /// Their keys.
    pub notices: Vec<String>,
    /// How many records its buffers have.
    pub records: usize,
}

impl Kept {
    /// All that `big-orders` leaves after steps with these orders.
    pub fn after(orders: &[&str]) -> Self {
        Self {
            count: (!orders.is_empty()).then_some(orders.len() as i64),
            indexed: orders.len() as isize,
            notices: orders.iter().map(ToString::to_string).collect(),
            records: orders.len(),
        }
    }
}

/// The first bytes of the records in the buffers of a component, or of the sender of its notices.
pub fn records_of(name: &str, for_notices: bool) -> Vec<u8> {
    let mut key = vec![4];
    key.extend_from_slice(id(name).as_uuid().as_bytes());
    key.push(for_notices.into());
    key
}

pub fn key_of(row: u8, name: &str, key: &str) -> Vec<u8> {
    let length = u32::try_from(name.len()).expect("a length");
    let mut bytes = vec![row];
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(name.as_bytes());
    bytes.extend_from_slice(key.as_bytes());
    bytes
}

pub async fn count_in(log: &dyn GraphLog, name: &str, key: &str) -> Option<i64> {
    let part = LogPart::Component(id(name));
    let count = log.get(&part, &key_of(0, "", key)).await.expect("a read");
    // A number below 128 is one byte in the state, and one below 256 has a byte before it.
    count.map(|bytes| match bytes[..] {
        [count] | [0xcc, count] => i64::from(count),
        _ => panic!("no small number: {bytes:?}"),
    })
}

pub async fn kept(log: &dyn GraphLog, name: &str) -> Kept {
    let part = LogPart::Component(id(name));
    let due = key_of(1, "due", "");
    let notices = log.scan(&part, &due, None, 1000).await.expect("a scan");
    let notices = notices
        .into_iter()
        .map(|(key, _)| key[due.len()..].to_vec());
    let of_the_buffers = records_of(name, false);
    let records = log.scan(&LogPart::Flow, &of_the_buffers, None, 100);
    let indexes = log.indexes(&id(name)).await.expect("the indexes");
    let indexed = indexes.result_index.get_value_count(0, OrderedFloat(1.0));
    Kept {
        count: count_in(log, name, "count").await,
        indexed: indexed.await.expect("a read"),
        notices: notices
            .map(|key| String::from_utf8(key).expect("a key"))
            .collect(),
        records: records.await.expect("a scan").len(),
    }
}

/// `orders`, which feeds `big-orders`: both Running, and the store has everything. The buffers
/// of `big-orders` keep each record for `email`, which is paused.
async fn stock(steps_behind: usize) -> Logged {
    let mut graph = stock_alone(steps_behind, Options::default()).await;
    graph.has_a_paused_reader("big-orders").await;
    graph
}

/// The same without `email`.
pub async fn stock_alone(steps_behind: usize, options: Options) -> Logged {
    let mut graph = Logged::with(steps_behind, options).await;
    graph.source("orders", 100).await;
    graph.reads::<Stock>("big-orders", "orders").await;
    graph
}

impl Logged {
    /// `email` has a place in the buffer of the sender, and takes nothing.
    pub async fn has_a_paused_reader(&mut self, sender: &str) {
        self.reads::<ScriptedReaction>("email", sender).await;
        self.host.runner.pauses(&id("email")).expect("a pause");
        self.host.gets_back("email").await;
        let paused = self.host.object("email").hooks().pause().await;
        paused.expect("`pause`");
        self.is_stored().await;
    }

    /// The writes since this one.
    pub fn since(&self, number: u64) -> Vec<GraphWrite> {
        let writes = self.written.writes.lock_recover();
        let new = writes.iter().filter(|write| write.number > number);
        new.cloned().collect()
    }

    /// How many records `big-orders` has sent.
    pub fn sent(&self) -> u64 {
        let ports = self.host.runner.ports_of(&id("big-orders"));
        ports.expect("the ports").outputs[0].sent
    }

    /// The step of `big-orders` with this order waits before its end, and the store has the push.
    async fn step_waits(&self, order: &str) -> Arc<Hold> {
        let end = end();
        end.set();
        self.host.push(order).await.expect("a push");
        end.entered().await;
        // The step goes on, so the graph is not idle. The line is.
        quiet().await;
        assert_eq!(self.now().not_stored, 0);
        end
    }

    /// The number of steps with a session that were given to the log.
    fn sessions_given(&self) -> usize {
        let writes = self.written.writes.lock_recover();
        writes.iter().filter(|it| it.session.is_some()).count()
    }

    /// What `email` got: each order, and the two counts of it.
    pub fn counts(&self) -> Vec<(String, Option<f64>, Option<f64>)> {
        let received = self.host.script("email").received();
        let counts = received.iter().map(|change| {
            (
                change.id().to_owned(),
                change.number("count"),
                change.number("indexed"),
            )
        });
        counts.collect()
    }
}

/// Whether the write has a change of this part, by the first bytes of its key.
pub fn puts(write: &GraphWrite, of: &LogPart, prefix: &[u8]) -> bool {
    let is_it = |change: &LogChange| matches!(change, LogChange::Put { part, key, .. } if part == of && key.starts_with(prefix));
    write.changes.iter().any(is_it)
}

pub fn deletes(write: &GraphWrite, of: &LogPart, deleted: &[u8]) -> bool {
    let is_it = |change: &LogChange| matches!(change, LogChange::Delete { part, key } if part == of && key == deleted);
    write.changes.iter().any(is_it)
}

/// The numbers of the changes that touch the bytes of a component.
fn of_components(write: &GraphWrite) -> usize {
    let is_it = |change: &&LogChange| match change {
        LogChange::Put { part, .. }
        | LogChange::Delete { part, .. }
        | LogChange::DeletePrefix { part, .. } => *part != LogPart::Flow,
        LogChange::Erase(_) => true,
    };
    write.changes.iter().filter(is_it).count()
}

// ---- One step, one write

#[tokio::test(start_paused = true)]
async fn l1_c6_a_step_is_one_write_with_its_state_its_index_its_notices_and_its_records() {
    let graph = stock(5).await;
    let end = graph.step_waits("o1").await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_write();
    end.release();
    held.entered().await.expect("the write of the step");
    // The graph has the step, and the store has nothing of it.
    assert_eq!((graph.sent(), graph.disk.writes()), (1, before));
    let log = &graph.written.log;
    assert_eq!(count_in(&**log, "big-orders", "count").await, None);
    let part = LogPart::Component(id("big-orders"));
    let rows = log.scan(&part, &[], None, 9);
    assert!(rows.await.expect("a scan").is_empty());
    let records = records_of("big-orders", false);
    let records = log.scan(&LogPart::Flow, &records, None, 9).await;
    assert!(records.expect("a scan").is_empty());

    held.release();
    graph.is_stored().await;
    assert_eq!(graph.disk.writes(), before + 1);
    let writes = graph.since(before);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].session, Some(id("big-orders")));
    let log = graph.opens_again().await;
    assert_eq!(kept(&*log, "big-orders").await, Kept::after(&["o1"]));
}

/// LG3: the write that says that the old one left erases it, and what the new one wrote comes
/// later. No step of the new one begins before its erasure, and nothing of the old one is left.
#[tokio::test(start_paused = true)]
async fn l1_the_state_goes_after_the_rows_of_the_flow() {
    let mut graph = stock_alone(50, Options::default()).await;
    for order in ["o1", "o2"] {
        graph.host.push(order).await.expect("a push");
    }
    graph.is_stored().await;
    let held = graph.disk.hold_write();
    graph.host.stop("big-orders").await;
    graph.host.leaves("big-orders").await;
    let removed = graph.host.runner.remove(&id("big-orders"));
    removed.expect("it is removed");
    graph.host.add::<Stock>("big-orders", 100);
    graph.host.connect("big-orders", "orders");
    graph.host.begins("big-orders").await;
    let push = graph.pushes_beside(["o3"]);
    quiet().await;
    held.release();
    push.await.expect("pushed");
    graph.is_stored().await;
    let log = graph.opens_again().await;
    let nobody_reads_it = Kept {
        records: 0,
        ..Kept::after(&["o3"])
    };
    assert_eq!(kept(&*log, "big-orders").await, nobody_reads_it);
}

#[tokio::test(start_paused = true)]
async fn l1_the_sessions_of_two_components_are_applied_in_the_order_of_the_flow() {
    let mut graph = Logged::new(10).await;
    graph.source("orders", 100).await;
    graph.source("returns", 100).await;
    graph.reads::<Stock>("sold", "orders").await;
    graph.reads::<Stock>("returned", "returns").await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_write();
    let returned = graph.push_beside("returns", "r1");
    quiet().await;
    let sold = graph.push_beside("orders", "o1");
    quiet().await;
    // Both steps have happened, and both sessions are open.
    assert_eq!((graph.now().not_stored, graph.disk.writes()), (4, before));
    for name in ["sold", "returned"] {
        let waits = graph.host.flow_of(name).waits_for_store;
        assert_eq!(waits, Some(StoreCall::Commit), "{name}");
    }
    held.release();
    for push in [returned, sold] {
        push.await.expect("no panic").expect("a push");
    }
    graph.is_stored().await;
    let sessions = graph.since(before);
    let sessions = sessions.iter().map(|write| write.session.clone());
    let sessions: Vec<_> = sessions.collect();
    assert_eq!(
        sessions,
        [None, Some(id("returned")), None, Some(id("sold"))]
    );
    let log = graph.opens_again().await;
    for (name, order) in [("returned", "r1"), ("sold", "o1")] {
        let nobody_reads_it = Kept {
            records: 0,
            ..Kept::after(&[order])
        };
        assert_eq!(kept(&*log, name).await, nobody_reads_it);
    }
}

/// The state that the source wrote, and where it is in the log that it reads.
#[tokio::test(start_paused = true)]
async fn l1_c6_a_push_is_one_write_with_the_state_of_its_source() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    graph.has_a_paused_reader("orders").await;
    let before = graph.disk.writes();
    let script = graph.host.script("orders");
    let outputs = script.outputs().await.expect("a run");
    let push = outputs.push("out", orders(["o1"])).with_state("last", 7);
    push.await.expect("a push");
    script
        .push_as_of("out", 12, orders(["o2"]))
        .await
        .expect_err("the first push had no position");
    graph.is_stored().await;
    assert_eq!(graph.disk.writes(), before + 1);
    let part = LogPart::Component(id("orders"));
    let write = &graph.since(before)[0];
    assert!(puts(write, &LogPart::Flow, &records_of("orders", false)));
    assert!(puts(write, &part, &key_of(0, "", "last")));
    assert!(puts(write, &part, &key_of(2, "out", "")));
    let log = graph.opens_again().await;
    assert_eq!(count_in(&*log, "orders", "last").await, Some(7));
}

/// B4: a push without state has the position alone, and only when it is another one.
#[tokio::test(start_paused = true)]
async fn l1_b4_the_position_of_a_push_is_in_its_write() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    let before = graph.disk.writes();
    let script = graph.host.script("orders");
    for position in [12, 12, 13] {
        let pushed = script.push_as_of("out", position, orders(["o1"])).await;
        pushed.expect("a push");
    }
    graph.is_stored().await;
    let part = LogPart::Component(id("orders"));
    let writes = graph.since(before);
    let has = writes.iter().map(|w| puts(w, &part, &key_of(2, "out", "")));
    assert_eq!(has.collect::<Vec<_>>(), [true, false, true]);
}

/// C4: a record of which `unwind` leaves nothing is a step without a session, and what
/// `unwind` remembers of it goes with the position.
#[tokio::test(start_paused = true)]
async fn l1_c4_what_a_transform_remembers_goes_with_a_step_that_the_component_does_not_see() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    graph.is_stored().await;
    // Only customers are left, and each order goes with all of its lines.
    let transforms = json!([
        {"kind": "unwind", "config": {
            "Order": [{"selector": "$.lines[*]", "label": "Line", "key": "$.id"}]
        }},
        {"kind": "map", "config": {"Customer": {"insert": [{}]}}},
    ]);
    let transforms: Vec<TransformEntry> = serde_json::from_value(transforms).expect("two");
    graph
        .host
        .add_with::<Stock>("big-orders", 1, json!({}), |plan| {
            plan.start = Start::Empty;
            plan.transforms.insert("in".to_owned(), transforms);
        });
    graph.is_stored().await;
    graph.host.connect("big-orders", "orders");
    graph.begins("big-orders").await;
    let before = graph.disk.writes();
    let order = Node::new("Order", "o1").set("lines", json!([{"id": "a"}]));
    let script = graph.host.script("orders");
    let pushed = script.push("out", Change::insert(order)).await;
    pushed.expect("a push");
    graph.is_stored().await;
    let writes = graph.since(before);
    assert_eq!(writes.len(), 2);
    let state = LogPart::Component(id("big-orders"));
    assert!(puts(&writes[1], &state, &[0]));
    assert_eq!(writes[1].session, None);
}

// ---- The reads

#[tokio::test(start_paused = true)]
async fn c6_a_step_reads_what_it_wrote() {
    let mut graph = stock_alone(10, Options::default()).await;
    graph.reads::<ScriptedReaction>("email", "big-orders").await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_write();
    let push = graph.pushes_beside(["o1"]);
    quiet().await;
    // The step has read both counts and is over, and the store has not even the push.
    assert_eq!((graph.sent(), graph.disk.writes()), (1, before));
    held.release();
    push.await.expect("pushed");
    graph.is_stored().await;
    // L3: `email` has it only now.
    assert_eq!(graph.counts(), [("o1".to_owned(), Some(1.0), Some(1.0))]);
}

#[tokio::test(start_paused = true)]
async fn l2_c6_the_next_step_reads_a_step_that_the_store_does_not_have() {
    let mut graph = stock_alone(2, Options::default()).await;
    graph.reads::<ScriptedReaction>("email", "big-orders").await;
    // Its steps take no place on the line.
    let email = graph.host.script("email").hold_step();
    let end = graph.step_waits("o1").await;
    graph.host.push("o2").await.expect("a push");
    quiet().await;
    let stored = graph.disk.hold_stored();
    end.release();
    stored.entered().await.expect("the first step is applied");
    quiet().await;
    // Both steps have happened, and the store does not say that it has the first.
    assert_eq!((graph.now().not_stored, graph.sent()), (2, 2));
    stored.release();
    email.release();
    graph.is_stored().await;
    let counts = [("o1", 1.0), ("o2", 2.0)];
    let counts = counts.map(|(order, count)| (order.to_owned(), Some(count), Some(count)));
    assert_eq!(graph.counts(), counts);
}

#[tokio::test(start_paused = true)]
async fn l1_the_next_session_of_a_component_waits_for_the_write_of_the_one_before() {
    let mut graph = stock(10).await;
    let end = graph.step_waits("o1").await;
    graph.host.push("o2").await.expect("a push");
    quiet().await;
    let first = graph.disk.hold_write();
    end.release();
    first.entered().await.expect("the first step");
    quiet().await;
    // The second step has not begun: its changes would be in the first session.
    assert_eq!(graph.sent(), 1);
    let waits = graph.host.flow_of("big-orders").waits_for_store;
    assert_eq!(waits, Some(StoreCall::Commit));
    // The write after it does not happen, and the store has the first one alone.
    graph.disk.crash_at_write(1);
    first.release();
    graph.host.gets_back("big-orders").await;
    assert_eq!(graph.sessions_given(), 2);
    let log = graph.opens_again().await;
    assert_eq!(kept(&*log, "big-orders").await, Kept::after(&["o1"]));
}

// ---- What leaves nothing

/// Nothing of `big-orders` is in the writes from this one on, but its end in the flow.
async fn has_nothing_new(graph: &Logged, before: u64, orders: &[&str]) {
    for write in graph.since(before) {
        assert_eq!((write.session.as_ref(), of_components(&write)), (None, 0));
        assert!(!puts(
            &write,
            &LogPart::Flow,
            &records_of("big-orders", false)
        ));
    }
    let log = graph.opens_again().await;
    assert_eq!(kept(&*log, "big-orders").await, Kept::after(orders));
}

#[tokio::test(start_paused = true)]
async fn c6_s5_a_step_that_fails_leaves_nothing_in_a_write() {
    let mut graph = stock(5).await;
    let end = graph.step_waits("bad").await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_write();
    end.release();
    let failure = graph.host.failure("big-orders").await;
    assert!(matches!(failure, Failure::Step { .. }), "{failure}");
    // The first write after the push is the end of the component, and no step.
    held.release();
    graph.host.gets_back("big-orders").await;
    graph.host.push("o2").await.expect("only it has failed");
    graph.is_stored().await;
    assert_eq!(graph.sent(), 0);
    has_nothing_new(&graph, before, &[]).await;
}

/// A change of the index that failed fails the step, also when the component goes on.
#[tokio::test(start_paused = true)]
async fn c6_s5_a_step_in_which_a_change_of_the_index_failed_is_a_failed_step() {
    let mut graph = stock(5).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let before = graph.disk.writes();
    // The count of the order, and then the change whose failure the component ignores.
    graph.disk.fail_index_change(2);
    let pushed = graph.host.push("ignores a change that failed").await;
    pushed.expect("a push");
    let failure = graph.host.failure("big-orders").await;
    let text = failure.to_string();
    assert!(text.contains("a change of the index failed"), "{text}");
    assert!(text.contains("lets this change of an index fail"), "{text}");
    graph.host.gets_back("big-orders").await;
    graph.is_stored().await;
    assert_eq!(graph.sent(), 1);
    has_nothing_new(&graph, before, &["o1"]).await;
}

/// The same in a memory graph. The store there has no counts to read, and that is no failure.
#[tokio::test(start_paused = true)]
async fn c6_s5_a_memory_graph_has_the_same_rule_for_a_change_of_the_index() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    let store = Arc::new(Store::default());
    host.add_with::<Stock>("big-orders", 100, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(index_store(&store));
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    host.push("o1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["o1"]);
    let pushed = host.push("ignores a change that failed").await;
    pushed.expect("a push");
    let failure = host.failure("big-orders").await;
    let text = failure.to_string();
    assert!(text.contains("a change of the index failed"), "{text}");
    quiet().await;
    assert_eq!(host.received("email"), ["o1"]);
}

/// L6: the second step waits, because its record would drop one that is not stored. The
/// component is stopped then.
#[tokio::test(start_paused = true)]
async fn a11_l2_a_step_that_gives_back_its_record_while_it_waits_for_the_line_leaves_nothing() {
    let mut graph = Logged::new(5).await;
    graph.source("orders", 100).await;
    graph.is_stored().await;
    graph.host.add::<Stock>("big-orders", 1);
    graph.is_stored().await;
    graph.host.connect("big-orders", "orders");
    graph.begins("big-orders").await;
    graph.has_a_paused_reader("big-orders").await;
    let end = graph.step_waits("o1").await;
    graph.host.push("o2").await.expect("a push");
    quiet().await;
    let before = graph.disk.writes() + 1;
    let stored = graph.disk.hold_stored();
    end.release();
    stored.entered().await.expect("the first step is applied");
    quiet().await;
    assert_eq!(graph.now().waiting, [id("big-orders")]);
    assert_eq!(graph.sent(), 1);
    let stopped = graph.host.runner.stops(&id("big-orders"), StopMode::Abort);
    stopped.expect("the line has room");
    graph.host.gets_back("big-orders").await;
    stored.release();
    graph.is_stored().await;
    has_nothing_new(&graph, before, &["o1"]).await;
}

/// A14, B6: the sender begins again while a step of its reader waits with an open session.
/// The write in which the reader begins again erases all of it, and the session does not hold
/// that write.
#[tokio::test(start_paused = true)]
async fn b6_l1_a_component_that_begins_again_is_erased_by_the_write_of_that_moment() {
    let mut graph = stock(20).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let _open = graph.step_waits("o2").await;
    graph.host.stop("orders").await;
    let before = graph.disk.writes();
    graph.host.build("orders", false);
    graph.host.start("orders").await;
    graph.is_stored().await;
    let erased = LogChange::Erase(id("big-orders"));
    let writes = graph.since(before);
    let erases = writes.iter().filter(|it| it.changes.contains(&erased));
    assert_eq!(erases.count(), 1);
    graph.host.push("o3").await.expect("a push");
    graph.is_stored().await;
    let log = graph.opens_again().await;
    // `email` has lost its place with the epoch, so no buffer keeps the order for it.
    let nobody_reads_it = Kept {
        records: 0,
        ..Kept::after(&["o3"])
    };
    assert_eq!(kept(&*log, "big-orders").await, nobody_reads_it);
}

#[tokio::test(start_paused = true)]
async fn l1_g4_an_abort_after_the_flow_took_the_step_does_not_cut_its_write() {
    let mut graph = stock(5).await;
    let end = graph.step_waits("o1").await;
    let held = graph.disk.hold_write();
    end.release();
    held.entered().await.expect("the write of the step");
    let stopped = graph.host.runner.stops(&id("big-orders"), StopMode::Abort);
    stopped.expect("the line has room");
    graph.host.nothing_came("big-orders").await;
    let flow = graph.host.flow_of("big-orders");
    assert_eq!(flow.waits_for_store, Some(StoreCall::Commit));
    assert_eq!(flow.put_off, []);
    held.release();
    graph.host.gets_back("big-orders").await;
    let ended_by = graph.host.ended_by("big-orders");
    assert_eq!(ended_by, EndedBy::Stop(StopMode::Abort));
    graph.is_stored().await;
    assert_eq!(graph.host.flow_of("big-orders").waits_for_store, None);
    let log = graph.opens_again().await;
    assert_eq!(kept(&*log, "big-orders").await, Kept::after(&["o1"]));
}

#[tokio::test(start_paused = true)]
async fn c10_l1_a_notice_that_is_sent_leaves_the_list_in_the_same_write() {
    let graph = stock(5).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let before = graph.disk.writes();
    tokio::time::sleep(HOUR).await;
    graph.is_stored().await;
    let writes = graph.since(before);
    let part = LogPart::Component(id("big-orders"));
    let due = key_of(1, "due", "o1");
    let sent = records_of("big-orders", true);
    let of_the_list = writes.iter().map(|it| deletes(it, &part, &due));
    let of_the_sender = writes.iter().map(|it| puts(it, &LogPart::Flow, &sent));
    // The notice, and then the step that has it.
    assert_eq!(of_the_list.collect::<Vec<_>>(), [true, false]);
    assert_eq!(of_the_sender.collect::<Vec<_>>(), [true, false]);
    let log = graph.opens_again().await;
    assert!(kept(&*log, "big-orders").await.notices.is_empty());
}

// ---- A store that fails, and a crash

#[tokio::test(start_paused = true)]
async fn l1_a_write_that_fails_leaves_the_one_error_and_no_half() {
    for steps_behind in [0, 1, 4] {
        let mut graph = stock(steps_behind).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let end = graph.step_waits("o2").await;
        graph.disk.fail_write(1);
        end.release();
        has_ended(&mut graph, &["orders", "big-orders"]).await;
        let log = graph.opens_again().await;
        assert_eq!(kept(&*log, "big-orders").await, Kept::after(&["o1"]));
    }
}

/// A `begin` or a call of an index that a closed log refuses is the failure of the store, and
/// the step of the component did not fail.
#[tokio::test(start_paused = true)]
async fn l1_an_index_that_a_closed_log_refuses_is_the_end_of_the_graph() {
    for in_the_step in [true, false] {
        let mut graph = stock(5).await;
        let end = graph.step_waits("o1").await;
        if !in_the_step {
            // The next step asks for its session after the log is closed.
            end.release();
            graph.is_stored().await;
        }
        graph.written.log.close().await.expect("closed");
        match in_the_step {
            true => end.release(),
            false => drop(graph.host.push("o2").await),
        }
        graph.host.gets_back("big-orders").await;
        assert_eq!(graph.host.ended_by("big-orders"), EndedBy::StoreFailed);
        graph.host.gets_back("orders").await;
        graph.host.no_event().await;
        let line = graph.host.runner.line();
        assert!(matches!(line, Err(RunnerError::StoreFailed(_))), "{line:?}");
    }
}

/// The graph has ended with its process, and no component has failed.
pub async fn has_crashed(graph: &mut Logged) {
    assert!(graph.disk.crashed());
    for name in ["orders", "big-orders"] {
        graph.host.gets_back(name).await;
        assert_eq!(graph.host.ended_by(name), EndedBy::StoreFailed);
    }
    graph.host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn l4_a_crash_at_a_write_at_zero_leaves_nothing_of_the_step() {
    let mut graph = stock(0).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let end = graph.step_waits("o2").await;
    graph.disk.crash_at_write(1);
    end.release();
    quiet().await;
    has_crashed(&mut graph).await;
    let log = graph.opens_again().await;
    assert_eq!(kept(&*log, "big-orders").await, Kept::after(&["o1"]));
}

/// The step has happened, the store has it, and the graph did not hear so.
#[tokio::test(start_paused = true)]
async fn l4_a_crash_after_a_write_at_zero_leaves_all_of_the_step() {
    let mut graph = stock(0).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let end = graph.step_waits("o2").await;
    graph.disk.crash_after_write(1);
    end.release();
    quiet().await;
    has_crashed(&mut graph).await;
    let log = graph.opens_again().await;
    assert_eq!(kept(&*log, "big-orders").await, Kept::after(&["o1", "o2"]));
}

// ---- The watcher

/// The outcome of a step, and the time of its commit.
type End = (StepOutcome, Option<Duration>);

/// Keeps the ends of the steps, with the time of a commit, and gives everything on.
#[derive(Default)]
struct Ends {
    seen: Seen,
    ends: Arc<std::sync::Mutex<Vec<End>>>,
}

/// The same for one component.
struct EndsOfIt {
    seen: Arc<dyn ComponentWatcher>,
    ends: Arc<std::sync::Mutex<Vec<End>>>,
}

impl Watcher for Ends {
    fn watches(&self, component: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let (seen, ends) = (self.seen.watches(component)?, self.ends.clone());
        Some(Arc::new(EndsOfIt { seen, ends }))
    }
}

impl ComponentWatcher for EndsOfIt {
    fn sees(&self, moment: Moment<'_>) {
        if let Moment::StepEnded {
            outcome, commit, ..
        } = &moment
        {
            self.ends.lock_recover().push((*outcome, *commit));
        }
        self.seen.sees(moment);
    }
}

#[tokio::test(start_paused = true)]
async fn l2_c6_a_step_that_waits_for_the_line_is_told_once() {
    let watcher = Arc::new(Ends::default());
    let options = Options {
        watcher: Some(watcher.clone()),
        ..Options::default()
    };
    let mut graph = stock_alone(1, options).await;
    graph.source("returns", 100).await;
    let end = graph.step_waits("o1").await;
    watcher.seen.of("big-orders");
    // Another push has the only place on the line.
    let held = graph.disk.hold_write();
    let push = graph.push_beside("returns", "r1");
    held.entered().await.expect("the push");
    end.release();
    quiet().await;
    assert_eq!(graph.now().waiting, [id("big-orders")]);
    assert_eq!(watcher.seen.of("big-orders"), Vec::<String>::new());
    held.release();
    push.await.expect("no panic").expect("a push");
    graph.is_stored().await;
    let told = watcher.seen.of("big-orders");
    assert_eq!(
        told,
        ["processed 1 of in", "sent 1 at out", "ended in Done"]
    );
    // The store has the step later, so its end has no time of a commit.
    assert_eq!(*watcher.ends.lock_recover(), [(StepOutcome::Done, None)]);
}

// ---- What a runner with a log refuses

/// L5, M1: the state and the indexes are in the log of the graph.
#[tokio::test(start_paused = true)]
async fn l5_m1_a_plan_that_names_its_own_store_is_refused() {
    let graph = Logged::new(5).await;
    graph.is_stored().await;
    let its_own: [fn(&mut ComponentPlan); 2] = [
        |plan| plan.state = Some(Arc::new(MemoryState::default())),
        |plan| plan.index = Some(index_store(&Arc::new(Store::default()))),
    ];
    for names in its_own {
        let plan = Host::plan::<Stock>("big-orders", 1, &json!({}), |plan| {
            plan.start = Start::Empty;
            names(plan);
        });
        let refused = graph.host.runner.add(plan);
        let is_it =
            matches!(&refused, Err(RunnerError::HasItsOwnStore(name)) if name == "big-orders");
        assert!(is_it, "{refused:?}");
    }
}
