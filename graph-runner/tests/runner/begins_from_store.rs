// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged graph in a new process: it goes on from what its store has (L4, LG4). A process
//! ends here as a crash ends it: nobody stops a component, and the next runner reads the log
//! that `disk` has kept.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        mpsc, Arc, Mutex, OnceLock, Weak,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_core_types::interface::{
    GraphLog, GraphLogError, GraphWrite, IndexSet, LogChange, LogPart, StorageDurability,
};
use drasi_graph_runner::{
    Command, ComponentPlan, ComponentWatcher, Doing, Failure, Input, LogOptions, Moment, Observed,
    Options, Runner, RunnerError, Start, StartedBy, Switch, Watched, Watcher, WholeGraph,
    WithoutAPlan,
};
use drasi_scripted_components::{
    ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;
use tokio::{runtime::Handle, time::sleep};

use crate::{
    exchange::{changes, input, no_change},
    host::{id, orders, quiet, Host, BEGIN},
    loads_logged::{erases, has_error, has_nothing, lost, rows_of, sender_is_replaced, swap},
    logged::{waits, Logged},
    observed::replays,
    one_write::{kept, stock_alone, Kept, Stock},
    transforms::transform,
    watch::Seen,
};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

/// The first bytes of the rows of the flow that belong to a component.
const COMPONENT: u8 = 1;
const EPOCH: u8 = 2;
const BUFFER: u8 = 3;
const RECORD: u8 = 4;
pub const READING: u8 = 5;

/// The rows of the flow of one component, of this kind.
pub async fn of_the_flow(log: &dyn GraphLog, kind: u8, name: &str) -> usize {
    let mut prefix = vec![kind];
    prefix.extend_from_slice(id(name).as_uuid().as_bytes());
    let rows = log.scan(&LogPart::Flow, &prefix, None, 1000).await;
    rows.expect("a scan").len()
}

fn at_begin() -> Options {
    Options {
        graph_time: Some(BEGIN),
        ..Options::default()
    }
}

impl Logged {
    /// The process ends, wherever it is. Nothing of it reaches the store any more.
    pub async fn ends(&mut self) {
        self.disk.restart();
        self.host.runner.close().await;
    }

    /// The next process begins, with the plans and the inputs that the host has now.
    async fn next_process(&mut self, steps_behind: usize) {
        let begun = self.tries_next(steps_behind, at_begin()).await;
        begun.expect("the graph begins");
    }

    pub async fn tries_next(
        &mut self,
        steps_behind: usize,
        options: Options,
    ) -> Result<(), RunnerError> {
        self.follows_the_log(self.opens_again().await);
        self.tries_this_log(steps_behind, options).await
    }

    /// The same with the log that the graph follows already.
    async fn tries_this_log(
        &mut self,
        steps_behind: usize,
        options: Options,
    ) -> Result<(), RunnerError> {
        let log = LogOptions {
            log: self.written.clone(),
            steps_behind,
        };
        self.host.in_a_new_process(options, log).await
    }

    /// The process ends, and the next one has its first write in the store.
    pub async fn crashes(&mut self, steps_behind: usize) {
        self.ends().await;
        self.next_process(steps_behind).await;
        self.is_stored().await;
    }

    /// The controller builds an object that goes on, and starts it.
    async fn goes_on(&mut self, name: &str) {
        self.is_built_again(name).await;
        self.host.start(name).await;
        quiet().await;
    }

    /// LG3: the component stops, and the store has its erase.
    pub async fn leaves_the_graph(&mut self, name: &str) {
        self.host.stop(name).await;
        self.is_stored().await;
        self.host.leaves(name).await;
        self.is_stored().await;
    }

    async fn is_built_again(&mut self, name: &str) {
        quiet().await;
        self.host.build(name, true);
        quiet().await;
    }

    pub async fn all_go_on(&mut self, names: &[&str]) {
        for name in names {
            self.goes_on(name).await;
        }
        self.is_stored().await;
    }

    /// The numbers of the writes that the present process has given to the log.
    fn first_write(&self) -> GraphWrite {
        self.written.writes.lock_recover()[0].clone()
    }

    /// C8: the Graph Time as `orders` can ask for it.
    fn graph_time(&self) -> GraphTime {
        let side = self.host.runner.graph_side(&id("orders"));
        side.expect("a component").graph_time()
    }

    /// The plan has the component no more.
    fn forgets(&mut self, name: &str) {
        self.host.plans.retain(|plan| plan.id != id(name));
        self.host
            .inputs
            .retain(|input| input.reader != id(name) && input.sender != id(name));
    }

    /// The epoch and the number in the id of each record that a component got.
    fn places(&self, name: &str) -> Vec<(u64, u64)> {
        let records = self.host.script(name).records();
        let places = records.iter().map(|record| record.id().position());
        places
            .map(|place| (place.epoch(), place.number()))
            .collect()
    }
}

/// `orders`, `big-orders`, which is a [`Stock`], and `email`, which has paused.
async fn stock(steps_behind: usize) -> Logged {
    let mut graph = stock_alone(steps_behind, Options::default()).await;
    graph.has_a_paused_reader("big-orders").await;
    graph
}

// ---- L4: what the store has

#[tokio::test(start_paused = true)]
async fn l4_a_new_runner_goes_on_from_what_the_store_has() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock(steps_behind).await;
        for order in ["o1", "o2"] {
            graph.host.push(order).await.expect("a push");
        }
        graph.is_stored().await;
        let has = kept(&*graph.written.log, "big-orders").await;
        assert_eq!(has, Kept::after(&["o1", "o2"]));

        graph.crashes(steps_behind).await;
        assert_eq!(kept(&*graph.written.log, "big-orders").await, has);
        // The process before had 1 as its choice, or none.
        assert_eq!(graph.now().steps_behind, steps_behind);
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        // `email` had its place, and the state and the index count on.
        let counts = [("o1", 1.0), ("o2", 2.0), ("o3", 3.0)];
        let counts = counts.map(|(order, n)| (order.to_owned(), Some(n), Some(n)));
        assert_eq!(graph.counts(), counts);
        let nothing_waits = Kept {
            records: 0,
            ..Kept::after(&["o1", "o2", "o3"])
        };
        let has = kept(&*graph.written.log, "big-orders").await;
        assert_eq!(has, nothing_waits);
        graph.host.no_event().await;
    }
}

/// How often each count and each order was seen says whether a step was whole.
fn is_whole(graph: &Logged) {
    let mut of_each: BTreeMap<String, (Option<i64>, Option<i64>)> = BTreeMap::new();
    let whole = |n: Option<f64>| n.map(|n| n as i64);
    for (order, count, indexed) in graph.counts() {
        assert_eq!(count, indexed, "a half of the step with {order}");
        let counts = (whole(count), whole(indexed));
        // A reaction can get a record again whose step the store did not have. It is the same.
        let before = of_each.insert(order.clone(), counts);
        assert!(before.is_none_or(|before| before == counts), "{order}");
    }
    let counts: BTreeSet<_> = of_each.values().map(|(count, _)| *count).collect();
    let expected: BTreeSet<_> = (1..=of_each.len() as i64).map(Some).collect();
    assert_eq!(counts, expected);
}

#[tokio::test(start_paused = true)]
async fn l4_a_crash_at_each_write_leaves_an_earlier_moment() {
    for steps_behind in [0, 1, 3] {
        for keeps_it in [false, true] {
            let mut crashes = 0;
            for at in 1.. {
                let mut graph = stock_alone(steps_behind, Options::default()).await;
                graph.reads::<ScriptedReaction>("email", "big-orders").await;
                match keeps_it {
                    true => graph.disk.crash_after_write(at),
                    false => graph.disk.crash_at_write(at),
                }
                let mut accepted = Vec::new();
                for order in ["o1", "o2", "o3"] {
                    if graph.host.push(order).await.is_ok() {
                        accepted.push(order);
                    }
                    quiet().await;
                }
                if !graph.disk.crashed() {
                    break;
                }
                crashes += 1;
                graph.crashes(steps_behind).await;
                let has = kept(&*graph.written.log, "big-orders").await;
                assert_eq!(has.count.unwrap_or(0), has.indexed as i64);
                assert_eq!(has.notices.len() as isize, has.indexed);
                graph.all_go_on(&["orders", "big-orders", "email"]).await;
                graph.host.push("last").await.expect("a push");
                graph.is_stored().await;
                is_whole(&graph);
                let received = graph.host.received("email");
                assert!(accepted.iter().all(|it| received.contains(&(*it).into())));
                assert_eq!(received.last().map(String::as_str), Some("last"));
                replays(&mut graph.host, &["orders", "big-orders", "email"]);
            }
            // Three pushes, three steps of each reader.
            assert_eq!(crashes, 9, "{steps_behind} {keeps_it}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn l4_a_log_that_cannot_be_read_is_refused_and_unchanged() {
    let garbage = |part, key: Vec<u8>| LogChange::Put {
        part,
        key,
        value: vec![1, 7],
    };
    let mut buffer = vec![BUFFER];
    buffer.extend_from_slice(id("orders").as_uuid().as_bytes());
    let damages = [
        garbage(LogPart::Flow, vec![99]),
        garbage(rows_of("big-orders"), vec![99, 0, 0, 0, 0]),
        LogChange::DeletePrefix {
            part: LogPart::Flow,
            prefix: buffer,
        },
    ];
    for damage in damages {
        let mut graph = Logged::line(1).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.ends().await;
        let log = graph.opens_again().await;
        let write = GraphWrite {
            number: log.stored_through() + 1,
            session: None,
            changes: vec![damage],
        };
        log.write(write).await.expect("a write");
        let before = graph.disk.writes();
        let refused = graph.tries_next(1, at_begin()).await;
        assert!(
            matches!(refused, Err(RunnerError::LogNotRead(_))),
            "{refused:?}"
        );
        quiet().await;
        assert_eq!(graph.disk.writes(), before);
    }
}

/// How a log ends one call of the first read.
#[derive(Clone, Debug)]
enum Fault {
    PanicsAtTheRowsOf(LogPart),
    FailsAtTheRowsOf(LogPart),
    PanicsAtItsNumber,
}

/// A log with one fault.
struct Faulty {
    log: Arc<dyn GraphLog>,
    fault: Mutex<Option<Fault>>,
}

impl Faulty {
    /// Whether this call has the fault. The next one has it no more.
    fn has(&self, is_it: impl Fn(&Fault) -> bool) -> bool {
        self.fault.lock_recover().take_if(|it| is_it(it)).is_some()
    }
}

#[async_trait]
impl GraphLog for Faulty {
    fn durability(&self) -> StorageDurability {
        self.log.durability()
    }

    fn stored_through(&self) -> u64 {
        if self.has(|it| matches!(it, Fault::PanicsAtItsNumber)) {
            panic!("a bad log");
        }
        self.log.stored_through()
    }

    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        self.log.stored(number).await
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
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
        if self.has(|it| matches!(it, Fault::PanicsAtTheRowsOf(of) if of == part)) {
            panic!("a bad log");
        }
        if self.has(|it| matches!(it, Fault::FailsAtTheRowsOf(of) if of == part)) {
            return Err(GraphLogError::Closed("a bad log".to_owned()));
        }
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

#[tokio::test(start_paused = true)]
async fn l4_a_log_that_panics_or_fails_in_the_first_read_is_refused_and_unchanged() {
    let faults = [
        Fault::PanicsAtTheRowsOf(LogPart::Flow),
        Fault::FailsAtTheRowsOf(LogPart::Flow),
        Fault::PanicsAtTheRowsOf(rows_of("big-orders")),
        Fault::FailsAtTheRowsOf(rows_of("big-orders")),
        Fault::PanicsAtItsNumber,
    ];
    for steps_behind in [0, 1, 3] {
        for fault in &faults {
            let mut graph = Logged::line(steps_behind).await;
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            graph.ends().await;
            let log = Faulty {
                log: graph.opens_again().await,
                fault: Mutex::new(Some(fault.clone())),
            };
            graph.follows_the_log(Arc::new(log));
            let before = graph.disk.writes();
            let refused = graph.tries_this_log(steps_behind, at_begin()).await;
            let is_it = matches!(&refused, Err(RunnerError::LogNotRead(cause))
                if cause.to_string().contains("a bad log"));
            assert!(is_it, "{fault:?}: {refused:?}");
            quiet().await;
            assert_eq!(graph.disk.writes(), before);
            assert!(graph.written.writes.lock_recover().is_empty());

            let begun = graph.tries_this_log(steps_behind, at_begin()).await;
            begun.expect("the graph begins");
            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o1", "o2"]);
            replays(&mut graph.host, &["orders", "big-orders", "email"]);
        }
    }
}

/// The calls that build a graph refuse the same.
#[tokio::test(start_paused = true)]
async fn l4_a_plan_that_is_refused_has_written_nothing() {
    let mut graph = Logged::line(1).await;
    graph.ends().await;
    let before = graph.disk.writes();
    let plans = graph.host.plans.clone();
    graph.host.plans.push(plans[0].clone());
    let refused = graph.tries_next(1, at_begin()).await;
    assert!(matches!(refused, Err(RunnerError::IsThere(_))));

    graph.host.plans = plans;
    graph.host.plan_of("email").start = Start::FromProvider(id("history"));
    let refused = graph.tries_next(1, at_begin()).await;
    assert!(matches!(refused, Err(RunnerError::UnknownComponent(_))));

    graph.host.plan_of("email").start = Start::Empty;
    let input = graph.host.input("big-orders", "email");
    let inputs = graph.host.inputs.clone();
    graph.host.inputs.push(input);
    let refused = graph.tries_next(1, at_begin()).await;
    assert!(matches!(refused, Err(RunnerError::NoSuchPort { .. })));
    quiet().await;
    assert_eq!(graph.disk.writes(), before);

    graph.host.inputs = inputs;
    graph.next_process(1).await;
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1"]);
}

/// L1: the watcher hears of each write once, after the graph has it.
#[tokio::test(start_paused = true)]
async fn l1_the_watcher_hears_of_each_write() {
    let seen = Arc::<Seen>::default();
    let options = Options {
        watcher: Some(seen.clone()),
        ..Options::default()
    };
    let mut graph = Logged::with(3, options).await;
    graph.source("orders", 100).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    for order in ["o1", "o2", "o3"] {
        graph.host.push(order).await.expect("a push");
    }
    graph.is_stored().await;
    let writes = seen.writes();
    let told = u64::try_from(writes.len()).expect("a count");
    assert_eq!(told, graph.disk.writes());
    assert!(writes.iter().all(|not_stored| *not_stored < 3));
    assert_eq!(writes.last(), Some(&0));
}

// ---- LG4, LG2: which component goes on

#[tokio::test(start_paused = true)]
async fn lg4_each_component_is_built_again_and_goes_on() {
    for steps_behind in [0, 1, 3] {
        for order in [
            ["orders", "big-orders", "email"],
            ["email", "big-orders", "orders"],
        ] {
            let mut graph = Logged::line(steps_behind).await;
            for order in ["o1", "o2"] {
                graph.host.push(order).await.expect("a push");
            }
            graph.is_stored().await;
            graph.crashes(steps_behind).await;
            graph.all_go_on(&order).await;
            graph.host.push("o3").await.expect("a push");
            graph.is_stored().await;
            // Nothing is lost, nothing comes twice, and no epoch is new.
            assert_eq!(graph.host.received("email"), ["o1", "o2", "o3"]);
            let epoch = graph.places("email")[0].0;
            let places = graph.places("email");
            assert_eq!(places, [(epoch, 1), (epoch, 2), (epoch, 3)]);
            let kinds = replays(&mut graph.host, &order);
            assert!(!kinds.contains("Restart"), "{kinds:?}");
            graph.host.no_event().await;
        }
    }
}

/// LG4, C9: the first object of `orders` came, and the store does not have that.
#[tokio::test(start_paused = true)]
async fn lg4_a_beginning_that_is_not_stored_is_made_again_with_its_epoch() {
    for steps_behind in [0, 1, 3] {
        let mut epochs = Vec::new();
        for crashes in [false, true] {
            let mut graph = Logged::new(steps_behind).await;
            graph.is_stored().await;
            graph.host.add::<ScriptedSource>("orders", 100);
            graph.is_stored().await;
            graph.host.add::<ScriptedReaction>("email", 100);
            graph.is_stored().await;
            graph.host.connect("email", "orders");
            if crashes {
                graph.disk.crash_at_write(1);
                graph.host.build("orders", false);
                quiet().await;
                graph.crashes(steps_behind).await;
            }
            graph.all_go_on(&["orders", "email"]).await;
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            epochs.push(graph.places("email"));
        }
        assert_eq!(epochs[0], epochs[1]);
        assert_eq!(epochs[0], [(2 * BEGIN.as_millis(), 1)]);
    }
}

#[tokio::test(start_paused = true)]
async fn lg4_g10_a_reader_without_a_place_waits() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.ends().await;
        // `audit` is new, and has no place in the buffer of `big-orders`.
        let plan = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        let audit = Host::plan::<ScriptedReaction>("audit", 1, &json!({}), plan);
        graph.host.plans_a::<ScriptedReaction>(audit, json!({}));
        let input = graph.host.input("audit", "big-orders");
        graph.host.inputs.push(input);
        graph.next_process(steps_behind).await;

        graph.goes_on("audit").await;
        graph.goes_on("email").await;
        // `email` keeps its place, and has only records to wait for.
        let position = |graph: &Logged, name| {
            let ports = graph.host.runner.ports_of(&id(name)).expect("the ports");
            ports.inputs[0].position
        };
        assert_eq!(position(&graph, "email"), Some(0));
        let nobody = graph.host.flow_of("email").senders_without_an_object;
        assert!(nobody.is_empty(), "{nobody:?}");
        assert_eq!(position(&graph, "audit"), None);
        let waits_for = graph.host.flow_of("audit").senders_without_an_object;
        assert_eq!(waits_for, [id("big-orders")]);
        assert_eq!(graph.host.times_ready("audit").await, 0);

        graph.is_built_again("big-orders").await;
        graph.is_stored().await;
        assert_eq!(position(&graph, "audit"), Some(0));
        assert_eq!(graph.host.times_ready("audit").await, 1);
        graph.host.start("big-orders").await;
        graph.goes_on("orders").await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        for name in ["audit", "email"] {
            assert_eq!(graph.host.received(name), ["o1"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn lg2_a_new_object_in_the_same_process_goes_on() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock(steps_behind).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.host.stop("big-orders").await;
        graph.is_stored().await;
        graph.host.object_gone("big-orders").expect("it is gone");
        graph.is_stored().await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        graph.goes_on("big-orders").await;
        graph.host.start("email").await;
        graph.is_stored().await;
        let counts = [("o1", 1.0), ("o2", 2.0)];
        let counts = counts.map(|(order, n)| (order.to_owned(), Some(n), Some(n)));
        assert_eq!(graph.counts(), counts);
        assert_eq!(graph.places("email")[0].0, graph.places("email")[1].0);
    }
    // The data of a memory graph goes with the object (G5).
    let mut host = Host::line().await;
    host.stop("big-orders").await;
    host.object_gone("big-orders").expect("it is gone");
    let refused = host.try_build("big-orders", true);
    assert!(matches!(refused, Err(RunnerError::NoDataToKeep(_))));
}

// ---- The record that the controller keeps with the data

/// The row of a component with it.
const MADE_WITH: u8 = 5;

/// The record of the component that this write has.
fn record_in(write: &GraphWrite, name: &str) -> Option<String> {
    let part = rows_of(name);
    let mut puts = write.changes.iter().filter_map(|change| match change {
        LogChange::Put {
            part: of,
            key,
            value,
        } if *of == part && key[0] == MADE_WITH => {
            Some(String::from_utf8_lossy(value).into_owned())
        }
        _ => None,
    });
    puts.next()
}

impl Logged {
    fn last_write(&self) -> u64 {
        let writes = self.written.writes.lock_recover();
        writes.last().map_or(0, |write| write.number)
    }

    /// The record in each write since this one that erases the component.
    fn erased_with(&self, since: u64, name: &str) -> Vec<Option<String>> {
        let writes = self.since(since).into_iter();
        let erases = writes.filter(|write| erases(write, name));
        erases.map(|write| record_in(&write, name)).collect()
    }
}

/// A component that begins again is erased by the write with which it begins, or by one before
/// that. Only the write of the beginning has the record: after a crash between the two the
/// component has no data, and a record would say that it has.
#[tokio::test(start_paused = true)]
async fn lg3_a_record_is_in_the_write_of_the_beginning() {
    let some = |record: &str| Some(record.to_owned());
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.host.records.insert("orders".into(), "orders 1");
        graph.host.records.insert("big-orders".into(), "big 1");
        graph.source("orders", 100).await;
        graph.reads::<Stock>("big-orders", "orders").await;
        graph.is_stored().await;
        assert_eq!(graph.erased_with(0, "orders"), [some("orders 1")]);
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;

        // Another object of `orders` begins again, and so does its reader (B7).
        graph.host.stop("orders").await;
        graph.is_stored().await;
        let since = graph.last_write();
        graph.host.records.insert("orders".into(), "orders 2");
        graph.begins("orders").await;
        graph.is_stored().await;
        assert_eq!(graph.erased_with(since, "orders"), [None, some("orders 2")]);
        assert_eq!(graph.erased_with(since, "big-orders"), [some("big 1")]);

        // Another object with its plan (UF2): the component leaves, and so does the sender of its
        // notices. Both begin again in this order.
        let since = graph.last_write();
        graph.host.records.insert("big-orders".into(), "big 2");
        let inputs = [input("big-orders", "in", "orders", "out")];
        let host = &mut graph.host;
        changes::<Stock>(host, "big-orders", &json!({}), &inputs, no_change).await;
        graph.is_stored().await;
        let erased = graph.erased_with(since, "big-orders");
        assert_eq!(erased, [None, None, some("big 2")]);

        for without_a_plan in [&[][..], &["big-orders"]] {
            graph.crashes_without(without_a_plan, steps_behind).await;
            assert_eq!(graph.host.record_of("orders"), some("orders 2"));
            assert_eq!(graph.host.record_of("big-orders"), some("big 2"));
        }

        let since = graph.last_write();
        graph.host.leaves_without_an_object("big-orders");
        graph.is_stored().await;
        assert_eq!(graph.erased_with(since, "big-orders"), [None]);
        assert_eq!(graph.host.record_of("big-orders"), None);

        // P5: the sender of `big-orders` is there again.
        let graph = sender_is_replaced(steps_behind, false).await;
        let runner = &graph.host.runner;
        let has = runner.has_record(&id("big-orders"), (*b"big 1").into());
        has.expect("a component");
        let since = graph.last_write();
        let (gone, back) = swap(&graph.host);
        runner.sender_is_back(&gone, &back).expect("it is back");
        graph.is_stored().await;
        assert_eq!(
            graph.erased_with(since, "big-orders"),
            [None, some("big 1")]
        );
    }
}

/// A host can give the record in a memory graph too. No store has it, and the data flows as without one.
#[tokio::test(start_paused = true)]
async fn lg2_a_memory_graph_writes_no_record() {
    let mut host = Host::new();
    for name in ["orders", "big-orders", "email"] {
        host.records.insert(name.to_owned(), "new");
    }
    host.source("orders", 100).await;
    host.model("big-orders", "orders", 100).await;
    host.reaction("email", "big-orders").await;
    host.push("o1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["o1"]);
}

/// An object gets new settings, or a new object goes on. No write is added for the record: the next
/// one of the component has it, so what comes of the new settings is never there without them.
#[tokio::test(start_paused = true)]
async fn lg2_a_new_record_goes_with_the_next_write_of_its_component() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.is_stored().await;
        let since = graph.last_write();
        for name in names {
            let has = graph.host.runner.has_record(&id(name), (*b"new").into());
            has.expect("a component");
        }
        quiet().await;
        assert_eq!(graph.last_write(), since);
        for (order, expected) in [("o1", Some("new")), ("o2", None)] {
            let since = graph.last_write();
            graph.host.push(order).await.expect("a push");
            graph.is_stored().await;
            let writes = graph.since(since);
            assert_eq!(writes.len(), names.len(), "{order}");
            // One step of each, in the order of the data.
            for (write, name) in writes.iter().zip(names) {
                assert_eq!(
                    record_in(write, name).as_deref(),
                    expected,
                    "{order}, {name}"
                );
            }
        }

        graph.host.stop("big-orders").await;
        graph.is_stored().await;
        let since = graph.last_write();
        graph.host.records.insert("big-orders".into(), "newer");
        graph.goes_on("big-orders").await;
        graph.is_stored().await;
        let with_it = |graph: &Logged| {
            let writes = graph.since(since).into_iter();
            writes
                .filter_map(|write| record_in(&write, "big-orders"))
                .count()
        };
        assert_eq!(with_it(&graph), 0);
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(with_it(&graph), 1);
        assert_eq!(graph.erased_with(since, "big-orders"), []);
        graph.crashes(steps_behind).await;
        assert_eq!(graph.host.record_of("big-orders").as_deref(), Some("newer"));
    }
}

/// The next process would not take the data with the record that the log has, and its component can
/// be at rest until then. So the record has a write of its own, also when the line has no room.
#[tokio::test(start_paused = true)]
async fn lg3_a_record_that_is_needed_at_once_waits_for_no_other_write() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.host.push("o1").await.expect("a push");
        graph.host.stop("big-orders").await;
        graph.is_stored().await;
        let since = graph.last_write();
        // The second time it is the same one, which the log has already.
        for _ in 0..2 {
            for name in names {
                let runner = &graph.host.runner;
                let has = runner.has_record_at_once(&id(name), (*b"new").into());
                has.expect("a component");
            }
            graph.is_stored().await;
        }
        let writes = graph.since(since);
        assert_eq!(writes.len(), names.len(), "{steps_behind}");
        for (write, name) in writes.iter().zip(names) {
            assert_eq!(record_in(write, name).as_deref(), Some("new"), "{name}");
            assert!(graph.erased_with(since, name).is_empty(), "{name}");
        }
        assert!(replays(&mut graph.host, &names).contains("WritesNoChange"));
        graph.crashes(steps_behind).await;
        for name in names {
            let record = graph.host.record_of(name);
            assert_eq!(record.as_deref(), Some("new"), "{name}");
        }
        graph.all_go_on(&names).await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    }
}

/// The sender of `big-orders` is there again, as another component, and the controller says so in the
/// record. The write with which `big-orders` takes its place there has it. So what the log gets after
/// that stays when the process ends before `big-orders` has done a step.
#[tokio::test(start_paused = true)]
async fn lg2_a_new_record_is_in_the_write_of_the_place() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 100).await;
        let big_orders = "big-orders";
        graph.reads::<ScriptedReaction>(big_orders, "orders").await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        for name in [big_orders, "orders"] {
            graph.host.stop(name).await;
            graph.is_stored().await;
        }
        graph.host.leaves("orders").await;
        graph.source("new orders", 100).await;
        graph.is_stored().await;
        let (gone, back) = swap(&graph.host);
        let runner = &graph.host.runner;
        runner.sender_is_back(&gone, &back).expect("it is back");
        graph.is_stored().await;
        graph.forgets("orders");
        graph.host.inputs.push(back);
        let runner = &graph.host.runner;
        let has = runner.has_record(&id(big_orders), (*b"new").into());
        has.expect("a component");
        graph.host.start_as(big_orders, StartedBy::Graph).await;
        graph.is_stored().await;
        let step = graph.host.script(big_orders).hold_step();
        graph.host.push_at("new orders", "n1", 1).await;
        step.entered().await.expect("the step");

        graph.crashes(steps_behind).await;
        let record = graph.host.record_of(big_orders);
        assert_eq!(record.as_deref(), Some("new"), "{steps_behind}");
        graph.all_go_on(&["new orders", big_orders]).await;
        assert_eq!(graph.host.received(big_orders), ["o1", "n1"]);
    }
}

// ---- LG3, LG5: the definition is not in the store

#[tokio::test(start_paused = true)]
async fn lg3_lg5_what_the_plan_lacks_is_erased_by_the_first_write() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock(steps_behind).await;
        graph.reads::<Stock>("audit", "orders").await;
        for order in ["o1", "o2"] {
            graph.host.push(order).await.expect("a push");
        }
        graph.is_stored().await;
        let log = graph.written.log.clone();
        assert_eq!(kept(&*log, "audit").await.count, Some(2));
        graph.ends().await;
        graph.forgets("audit");
        graph.next_process(steps_behind).await;
        graph.is_stored().await;

        assert!(erases(&graph.first_write(), "audit"));
        assert!(!erases(&graph.first_write(), "big-orders"));
        let log = graph.written.log.clone();
        has_nothing(&*log, "audit").await;
        for kind in [COMPONENT, BUFFER, RECORD, READING] {
            assert_eq!(of_the_flow(&*log, kind, "audit").await, 0, "{kind}");
        }
        // C9: its epoch stays, and that of the sender of its notices.
        assert_eq!(of_the_flow(&*log, EPOCH, "audit").await, 2);

        // It holds no place, so the others go on without it. Added again, it begins.
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o2", "o3"]);
        graph.reads::<Stock>("audit", "orders").await;
        graph.host.push("o4").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(kept(&*log, "audit").await.count, Some(1));
    }
}

#[tokio::test(start_paused = true)]
async fn lg4_lg5_what_the_store_lacks_begins_with_the_switch_of_its_plan() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.ends().await;
        for (name, is_on) in [("on", true), ("off", false)] {
            let plan = Host::plan::<ScriptedReaction>(name, 1, &json!({}), |plan| {
                plan.start = Start::Empty;
                plan.switched_on = is_on;
            });
            graph.host.plans_a::<ScriptedReaction>(plan, json!({}));
            let input = graph.host.input(name, "orders");
            graph.host.inputs.push(input);
        }
        graph.next_process(steps_behind).await;
        graph
            .all_go_on(&["orders", "big-orders", "email", "on", "off"])
            .await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("on"), ["o1"]);
        assert!(graph.host.received("off").is_empty());
        assert!(!graph.host.flow_of("off").switched_on);
        graph.host.command("off", Command::Start);
        graph.is_stored().await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("off"), ["o2"]);
    }
}

#[tokio::test(start_paused = true)]
async fn lg5_a13_a_switch_is_as_the_plan_says_and_a_drain_is_over() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        // The user drains `big-orders`, and the process ends in the drain.
        let step = graph.host.script("big-orders").hold_step();
        graph.host.push("o1").await.expect("a push");
        step.entered().await.expect("the step");
        quiet().await;
        graph.host.command("big-orders", Command::Drain);
        quiet().await;
        assert_eq!(graph.host.flow_of("big-orders").switch, Switch::Draining);
        graph.ends().await;
        graph.host.plan_of("big-orders").switched_on = false;
        graph.next_process(steps_behind).await;
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        let flow = graph.host.flow_of("big-orders");
        assert_eq!((flow.switched_on, flow.switch), (false, Switch::Off));
        assert!(graph.host.received("email").is_empty());

        // A start goes on with what waited (F1).
        graph.host.command("big-orders", Command::Start);
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1"]);
        graph.ends().await;
        // The store has a switch that is on, and the plan counts.
        graph.next_process(steps_behind).await;
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        assert_eq!(graph.host.flow_of("big-orders").switch, Switch::Off);
        graph.host.plan_of("big-orders").switched_on = true;
        graph.crashes(steps_behind).await;
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
    }
}

// ---- LG6: an error of the store

/// The first start fails with the error of the store, and the second one of a person ends it.
async fn fails_once(graph: &mut Logged, name: &str) {
    assert!(graph.host.told_behind().await.is_empty());
    graph.host.start_as(name, StartedBy::Graph).await;
    let failure = graph.host.failure(name).await;
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
    graph.host.fail(name).await;
    graph.is_stored().await;
    assert_eq!(graph.host.times_ready(name).await, 0);
    let refused = graph.host.try_start(name, StartedBy::Graph).await;
    assert!(matches!(refused, Err(RunnerError::InError { .. })));
    graph.host.start(name).await;
    graph.is_stored().await;
    assert_eq!(graph.doing(name), Doing::Processes);
    assert_eq!(graph.host.times_ready(name).await, 1);
    graph.host.no_event().await;
}

/// `big-orders` lost its place in the load of its starting data. The flow does not know it, and
/// the store has a row for it.
async fn lost_at_the_load(steps_behind: usize) -> Logged {
    let mut graph = sender_is_replaced(steps_behind, true).await;
    let (gone, back) = swap(&graph.host);
    let done = graph.host.runner.sender_is_back(&gone, &back);
    done.expect("it is back");
    graph.is_stored().await;
    graph.forgets("orders");
    graph.host.inputs.push(back);
    assert!(has_error(&*graph.written.log, "big-orders").await);
    graph
}

#[tokio::test(start_paused = true)]
async fn lg6_g9_a_stored_error_fails_the_first_start() {
    for steps_behind in [0, 1, 3] {
        for at_a_load in [false, true] {
            let (mut graph, orders) = match at_a_load {
                true => (lost_at_the_load(steps_behind).await, "new orders"),
                false => (lost(steps_behind).await, "orders"),
            };
            graph.ends().await;
            let seen = Arc::<Seen>::default();
            let options = Options {
                watcher: Some(seen.clone()),
                ..at_begin()
            };
            let begun = graph.tries_next(steps_behind, options).await;
            begun.expect("the graph begins");
            graph.is_stored().await;
            assert_eq!(
                has_error(&*graph.written.log, "big-orders").await,
                at_a_load
            );
            graph.all_go_on(&[orders, "email"]).await;
            let sender = graph.host.script(orders);
            let pushed = sender.push("out", self::orders(["p1"])).await;
            pushed.expect("a push");
            graph.is_built_again("big-orders").await;
            fails_once(&mut graph, "big-orders").await;
            assert!(!has_error(&*graph.written.log, "big-orders").await);
            let told = seen.of("big-orders");
            assert!(!told.iter().any(|it| it.starts_with("lost")), "{told:?}");
            replays(&mut graph.host, &[orders, "big-orders", "email"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn lg6_a_kept_error_outlives_a_new_object() {
    for steps_behind in [0, 1, 3] {
        for at_a_load in [false, true] {
            let mut graph = match at_a_load {
                true => lost_at_the_load(steps_behind).await,
                false => lost(steps_behind).await,
            };
            graph.host.object_gone("big-orders").expect("it is gone");
            graph.is_stored().await;
            assert_eq!(
                has_error(&*graph.written.log, "big-orders").await,
                at_a_load
            );
            graph.host.told_behind().await;
            graph.is_built_again("big-orders").await;
            let ready = graph.host.times_ready("big-orders").await;
            graph.host.start_as("big-orders", StartedBy::Graph).await;
            let (failure, loads) = graph.host.failure_and_loads("big-orders").await;
            assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
            assert_eq!(loads, at_a_load, "{steps_behind} steps behind");
            graph.host.fail("big-orders").await;
            graph.is_stored().await;
            assert_eq!(graph.host.times_ready("big-orders").await, ready);
            graph.host.start("big-orders").await;
            graph.is_stored().await;
            assert_eq!(graph.doing("big-orders"), Doing::Processes);
        }
    }
    // G5: in a memory graph the error goes with the object. `email` lost its place while it was
    // stopped, and nobody hears a failure at the start of its next object.
    let mut host = Host::two_readers(1).await;
    host.stop("email").await;
    host.pushes(["o1", "o2"]).await;
    let told = host.told_behind().await;
    let lost = told.iter().filter(|told| told.contains(" lost "));
    assert_eq!(lost.count(), 1, "{told:?}");
    assert_eq!(host.flow_of("email").doing, Doing::Failed);
    host.object_gone("email").expect("it is gone");
    assert_ne!(host.flow_of("email").doing, Doing::Failed);
    host.build("email", false);
    host.start_as("email", StartedBy::Graph).await;
    host.no_event().await;
    host.push("o3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["o3"]);
}

// ---- G6, S8: the plan has changed

/// The plan of `big-orders` with these OUT ports.
pub fn with_outputs(graph: &mut Logged, outputs: &[&str]) {
    let settings = json!({ "outputs": outputs });
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    let plan = Host::plan::<ScriptedModel>("big-orders", 100, &settings, empty);
    *graph.host.plan_of("big-orders") = plan;
    graph.host.settings("big-orders", settings);
}

#[tokio::test(start_paused = true)]
async fn g6_ports_that_changed_while_the_process_was_down_begin_again() {
    let (one, two): (&[&str], &[&str]) = (&["out"], &["out", "more"]);
    for steps_behind in [0, 1, 3] {
        for (before, after) in [(one, two), (two, one)] {
            let mut graph = Logged::line(steps_behind).await;
            with_outputs(&mut graph, before);
            graph.crashes(steps_behind).await;
            graph.goes_on("orders").await;
            graph.goes_on("big-orders").await;
            // `email` takes nothing, so the buffers have records.
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            let log = graph.written.log.clone();
            assert_eq!(of_the_flow(&*log, BUFFER, "big-orders").await, before.len());
            let old = replays(&mut graph.host, &["orders", "big-orders"]);
            assert!(old.contains("Began"));

            graph.ends().await;
            with_outputs(&mut graph, after);
            graph.next_process(steps_behind).await;
            graph.is_stored().await;
            assert!(erases(&graph.first_write(), "big-orders"));
            let log = graph.written.log.clone();
            assert_eq!(of_the_flow(&*log, BUFFER, "big-orders").await, after.len());
            assert_eq!(of_the_flow(&*log, RECORD, "big-orders").await, 0);

            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            // B7: `email` restarted, and `o1` was of the life before.
            assert!(graph.host.received("email").is_empty());
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2"]);
            graph.crashes(steps_behind).await;
            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            graph.host.push("o3").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2", "o3"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn s8_the_size_of_the_plan_counts_after_a_new_beginning() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 4).await;
        graph.reads::<ScriptedReaction>("email", "orders").await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        for size in [8, 2] {
            graph.ends().await;
            let size = NonZeroUsize::new(size).expect("a size");
            let plan = graph.host.plan_of("orders");
            plan.buffers.insert("out".to_owned(), size);
            graph.next_process(steps_behind).await;
            graph.all_go_on(&["orders", "email"]).await;
            let ports = graph.host.runner.ports_of(&id("orders"));
            assert_eq!(ports.expect("the ports").outputs[0].size, size.get());
            // It is in the store, so the next process has nothing to change.
            graph.crashes(steps_behind).await;
            graph.all_go_on(&["orders", "email"]).await;
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
        }
        assert_eq!(graph.host.received("email"), ["o1", "o2", "o2"]);
        let observed = replays_and_counts(&mut graph.host, &["orders", "email"], "Resize");
        assert_eq!(observed, 2);
    }
}

/// How many of the actions are of this kind. All of them replay.
fn replays_and_counts(host: &mut Host, names: &[&str], kind: &str) -> usize {
    let mut all = Vec::new();
    while let Ok(action) = host.observed.try_recv() {
        all.push(action);
    }
    let is_it = |action: &&Observed| format!("{action:?}").starts_with(kind);
    let count = all.iter().filter(is_it).count();
    let (sender, observed) = tokio::sync::mpsc::unbounded_channel();
    for action in all {
        sender.send(action).expect("the test reads it");
    }
    host.observed = observed;
    replays(host, names);
    count
}

#[tokio::test(start_paused = true)]
async fn g6_two_readers_with_other_inputs_leave_no_old_row() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock(steps_behind).await;
        graph.source("returns", 100).await;
        graph.reads::<Stock>("stock", "orders").await;
        for order in ["o1", "o2"] {
            graph.host.push(order).await.expect("a push");
        }
        graph.is_stored().await;
        graph.ends().await;
        for input in &mut graph.host.inputs {
            if input.sender == id("orders") {
                input.sender = id("returns");
            }
        }
        graph.next_process(steps_behind).await;
        graph.is_stored().await;
        let (first, log) = (graph.first_write(), graph.written.log.clone());
        for name in ["big-orders", "stock"] {
            assert!(erases(&first, name), "{name}");
            has_nothing(&*log, name).await;
        }
        graph
            .all_go_on(&["orders", "returns", "big-orders", "stock", "email"])
            .await;
        let returned = graph.push_beside("returns", "r1");
        returned.await.expect("no panic").expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["r1"]);
        for name in ["big-orders", "stock"] {
            // In memory too: the first count is 1.
            assert_eq!(kept(&*log, name).await.count, Some(1));
            // One position for `in`, and one for its own notices. None at `orders`.
            assert_eq!(of_the_flow(&*log, READING, name).await, 2);
        }
    }
}

/// The input is another one with another IN port, also between the same two components.
#[tokio::test(start_paused = true)]
async fn g6_an_in_port_with_another_name_begins_again_and_leaves_no_old_position() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.ends().await;
        let settings = json!({"inputs": ["orders"]});
        let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        let plan = Host::plan::<ScriptedModel>("big-orders", 100, &settings, empty);
        *graph.host.plan_of("big-orders") = plan;
        graph.host.settings("big-orders", settings);
        let mut inputs = graph.host.inputs.iter_mut();
        let input = inputs.find(|input| input.reader == id("big-orders"));
        input.expect("an input").in_port = "orders".to_owned();
        graph.next_process(steps_behind).await;
        graph.is_stored().await;
        assert!(erases(&graph.first_write(), "big-orders"));
        let log = graph.written.log.clone();
        assert_eq!(of_the_flow(&*log, READING, "big-orders").await, 0);
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(of_the_flow(&*log, READING, "big-orders").await, 1);
        assert_eq!(graph.host.received("email"), ["o1", "o2"]);
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

// ---- B4, C10: what goes with the state

#[tokio::test(start_paused = true)]
async fn b4_a_reader_skips_what_its_starting_data_has_after_a_crash() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        let sender = graph.host.script("orders");
        sender.present_state_as_of(7, orders(["o1"]));
        graph.source("orders", 100).await;
        graph
            .loads::<Stock>("big-orders", "orders", Start::FromInputs)
            .await;
        graph.is_stored().await;
        graph.host.stop("big-orders").await;
        graph.is_stored().await;
        for (position, order) in [(7, "o1"), (8, "o2")] {
            let pushed = sender.push_as_of("out", position, orders([order])).await;
            pushed.expect("a push");
        }
        graph.is_stored().await;
        graph.crashes(steps_behind).await;
        graph.all_go_on(&["orders", "big-orders"]).await;
        let has = kept(&*graph.written.log, "big-orders").await;
        assert_eq!(
            (has.count, has.notices),
            (Some(2), vec!["o1".into(), "o2".into()])
        );
        // Row 2: the source goes on in its log, and not before its end.
        let refused = sender.push_as_of("out", 3, orders(["old"])).await;
        refused.expect_err("it is older than the last one");
        let pushed = sender.push_as_of("out", 9, orders(["o3"])).await;
        pushed.expect("a push");
        graph.is_stored().await;
        let has = kept(&*graph.written.log, "big-orders").await;
        assert_eq!(has.count, Some(3));
    }
}

#[tokio::test(start_paused = true)]
async fn c10_a_stored_notice_comes_once_after_a_crash() {
    for steps_behind in [0, 1, 3] {
        for is_due in [false, true] {
            let mut graph = stock(steps_behind).await;
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            graph.ends().await;
            // The notice is due an hour after the beginning.
            let away = if is_due { 90 * MINUTE } else { 30 * MINUTE };
            let options = Options {
                graph_time: Some(BEGIN + away),
                ..Options::default()
            };
            let begun = graph.tries_next(steps_behind, options).await;
            begun.expect("the graph begins");
            graph.is_stored().await;
            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            let times = |graph: &Logged| graph.host.received("email").len();
            // The order itself, and then its notice.
            assert_eq!(times(&graph), 1 + usize::from(is_due));
            sleep(40 * MINUTE).await;
            graph.is_stored().await;
            assert_eq!(times(&graph), 2);
            assert!(kept(&*graph.written.log, "big-orders")
                .await
                .notices
                .is_empty());
            graph.crashes(steps_behind).await;
            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            sleep(2 * 60 * MINUTE).await;
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o1", "o1"]);
            replays(&mut graph.host, &["orders", "big-orders", "email"]);
        }
    }
}

// ---- A16, C9, L3: the ids and the answers

/// C5, A14: what a record has waited is not stored. So `left`, which is back when `joined` works
/// again, has a whole window to give its first record.
#[tokio::test(start_paused = true)]
async fn c5_the_window_begins_again_after_a_crash() {
    const WINDOW: Duration = Duration::from_millis(200);
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        for name in ["left", "right"] {
            graph.source(name, 100).await;
        }
        let settings = json!({"inputs": ["l", "r"]});
        let host = &mut graph.host;
        host.add_with::<ScriptedModel>("joined", 100, settings, |plan| {
            plan.start = Start::Empty;
            plan.reorder_window = WINDOW;
        });
        host.connect_to("joined", "l", "left");
        host.connect_to("joined", "r", "right");
        graph.begins("joined").await;
        graph.host.push_at("right", "20", 20).await;
        graph.is_stored().await;
        sleep(WINDOW * 3 / 4).await;
        assert!(graph.host.received("joined").is_empty());

        graph.crashes(steps_behind).await;
        graph.all_go_on(&["left", "right", "joined"]).await;
        sleep(WINDOW * 3 / 4).await;
        assert!(graph.host.received("joined").is_empty());
        graph.host.push_at("left", "10", 10).await;
        quiet().await;
        assert_eq!(graph.host.received("joined"), ["10"]);
        sleep(WINDOW / 2).await;
        assert_eq!(graph.host.received("joined"), ["10", "20"]);
        assert_eq!(graph.host.flow_of("joined").late, 0);
    }
}

/// The ids of the records that `orders` made, in their order.
fn made_by_orders(host: &mut Host) -> Vec<RecordId> {
    let mut made = Vec::new();
    while let Ok(action) = host.observed.try_recv() {
        if let Observed::Create { records, .. } = action {
            made.extend(records.into_iter().map(|(_, id)| id));
        }
    }
    made.retain(|made| *made.component() == id("orders"));
    made
}

#[tokio::test(start_paused = true)]
async fn a16_c9_a_push_that_was_not_stored_gets_its_old_id() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.disk.crash_at_write(1);
        graph.host.push("o2").await.expect_err("the process ended");
        let before = made_by_orders(&mut graph.host);
        assert_eq!(before.len(), 2);
        graph.crashes(steps_behind).await;
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(made_by_orders(&mut graph.host), before[1..]);
        assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    }
}

#[tokio::test(start_paused = true)]
async fn a16_a_load_that_was_cut_begins_again() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.stock_loads(orders(["o1", "o2"])).await;
        // Another write says that the component loads.
        graph.host.push("p1").await.expect("a push");
        quiet().await;
        graph.ends().await;
        graph.next_process(steps_behind).await;
        graph.is_stored().await;
        has_nothing(&*graph.written.log, "big-orders").await;
        graph.all_go_on(&["orders", "big-orders"]).await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        let has = kept(&*graph.written.log, "big-orders").await;
        assert_eq!((has.count, has.indexed), (Some(2), 2));
        assert_eq!(graph.host.times_ready("big-orders").await, 1);
    }
}

#[tokio::test(start_paused = true)]
async fn l3_no_accepted_push_is_taken_back() {
    for steps_behind in [0, 1, 3] {
        for at in 1..=12 {
            let mut graph = Logged::line(steps_behind).await;
            graph.disk.crash_at_write(at);
            let texts = ["o1", "o2", "o3", "o4", "o5"];
            let pushes = texts.map(|order| graph.push_beside("orders", order));
            let mut accepted = Vec::new();
            for (order, push) in texts.into_iter().zip(pushes) {
                if push.await.expect("no panic").is_ok() {
                    accepted.push(order);
                }
            }
            quiet().await;
            graph.crashes(steps_behind).await;
            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            let received = graph.host.received("email");
            let has: BTreeSet<_> = received.iter().map(String::as_str).collect();
            // Exactly those: `disk` had no write whose answer was lost.
            assert_eq!(has, accepted.into_iter().collect(), "{at}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn c9_no_id_comes_twice_over_three_processes() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.host.script("orders").present_state(orders(["o0"]));
        graph.source("orders", 100).await;
        graph.reads::<ScriptedReaction>("email", "orders").await;
        for process in 0..3 {
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            // `audit` comes, loads and leaves. In the last process it is there again.
            graph
                .loads::<ScriptedModel>("audit", "orders", Start::FromInputs)
                .await;
            graph.is_stored().await;
            graph.reads::<ScriptedReaction>("log", "audit").await;
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            if process == 2 {
                replays(&mut graph.host, &["orders", "email", "audit", "log"]);
            }
            graph.ends().await;
            graph.forgets("audit");
            graph.forgets("log");
            if process < 2 {
                graph.next_process(steps_behind).await;
                graph.all_go_on(&["orders", "email"]).await;
            }
        }
        // `email` never began again, so it has each record of `orders` once.
        for (name, records) in [("email", 6), ("audit", 6), ("log", 3)] {
            let got = graph.host.script(name).records();
            let ids: BTreeSet<_> = got.iter().map(|it| format!("{:?}", it.id())).collect();
            assert_eq!((got.len(), ids.len()), (records, records), "{name}");
        }
    }
}

/// `orders` gets another plan, and the process ends before it has an object for it. The log has only
/// the epoch of it then, and the next process does not know it. Later it is there again.
#[tokio::test(start_paused = true)]
async fn c9_a_component_that_left_without_a_new_beginning_gives_no_id_again() {
    let mut graph = Logged::new(1).await;
    graph.source("orders", 100).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;

    let host = &mut graph.host;
    let prepared = host.prepares::<ScriptedSource>("orders", &json!({}), &[], no_change);
    host.stop("orders").await;
    host.object_gone("orders").expect("it is gone");
    let got = host.runner.gets_its_place(&prepared.expect("prepared"));
    got.expect("its place");
    graph.is_stored().await;
    graph.ends().await;
    graph.forgets("orders");
    graph.next_process(1).await;

    graph.source("orders", 100).await;
    graph.host.connect("email", "orders");
    graph.all_go_on(&["email"]).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    let places = graph.places("email");
    assert!(places.len() == 2 && places[0] != places[1], "{places:?}");
}

// ---- C8: the time

#[tokio::test(start_paused = true)]
async fn c8_the_graph_time_is_never_before_the_stored_one() {
    let hour = 60 * MINUTE;
    for clock in ["given", "of the host", "of the system"] {
        // The time of the store is of this century, and far after the clock of the system.
        let late = GraphTime::from_millis(9_000_000_000_000);
        let first = Options {
            graph_time: Some(late),
            ..Options::default()
        };
        let mut graph = Logged::beginning(1, first).await;
        graph.source("orders", 100).await;
        graph.reads::<ScriptedReaction>("email", "orders").await;
        // The last write is that of the stop. The store has the time at which the line took it,
        // and that is after the beginning. The hour comes later, so no write has it.
        graph.host.stop("email").await;
        graph.is_stored().await;
        let stored = late + Duration::from_millis(1);
        sleep(hour).await;
        assert!(graph.graph_time() >= late + hour);
        graph.ends().await;

        let said = Arc::new(std::sync::Mutex::new(BEGIN));
        let options = match clock {
            "given" => at_begin(),
            "of the host" => Options {
                clock: Some({
                    let said = said.clone();
                    Arc::new(move || *said.lock_recover())
                }),
                ..Options::default()
            },
            _ => Options::default(),
        };
        let begun = graph.tries_next(1, options).await;
        begun.expect("the graph begins");
        graph.is_stored().await;
        let now = graph.graph_time();
        assert!(now >= stored, "{clock}: {now:?} {stored:?}");
        // The hour is in no write, and the clock was set back: nobody knows of it any more.
        assert!(now < stored + hour, "{clock}: {now:?} {stored:?}");
        // The same clock is followed.
        sleep(MINUTE).await;
        let later = graph.graph_time();
        match clock {
            "given" => assert!(later >= now + MINUTE),
            "of the host" => {
                assert_eq!(later, now);
                *said.lock_recover() = now + hour;
                assert_eq!(graph.graph_time(), now + hour);
            }
            _ => assert!(later >= now),
        }
        graph.all_go_on(&["orders", "email"]).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1"]);
    }
}

/// The clock of the host, which says what the test has set. It is the same one in each process.
struct HostClock(Arc<AtomicU64>);

impl HostClock {
    fn new() -> Self {
        Self(Arc::new(AtomicU64::new(BEGIN.as_millis())))
    }

    fn says(&self, time: GraphTime) {
        self.0.store(time.as_millis(), SeqCst);
    }

    fn options(&self) -> Options {
        let says = self.0.clone();
        Options {
            clock: Some(Arc::new(move || GraphTime::from_millis(says.load(SeqCst)))),
            ..Options::default()
        }
    }

    /// The process ends, the clock says this, and the next process begins.
    async fn says_after_a_crash(&self, time: GraphTime, graph: &mut Logged, steps_behind: usize) {
        graph.ends().await;
        self.says(time);
        let begun = graph.tries_next(steps_behind, self.options()).await;
        begun.expect("the graph begins");
    }
}

/// The graph goes on, and the flow alone takes the whole run.
async fn goes_on_and_replays(graph: &mut Logged) {
    let names = ["orders", "big-orders", "email"];
    graph.all_go_on(&names).await;
    graph.host.push("last").await.expect("a push");
    graph.is_stored().await;
    let received = graph.host.received("email");
    assert_eq!(received.last().map(String::as_str), Some("last"));
    replays(&mut graph.host, &names);
}

#[tokio::test(start_paused = true)]
async fn c8_a_new_process_begins_no_earlier_than_the_time_that_was_told() {
    for steps_behind in [0, 1, 3] {
        let clock = HostClock::new();
        let mut graph = Logged::line_with(steps_behind, clock.options()).await;
        clock.says(BEGIN + HOUR);
        let told = graph.graph_time();
        assert_eq!(told, BEGIN + HOUR);
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        clock
            .says_after_a_crash(BEGIN, &mut graph, steps_behind)
            .await;
        assert_eq!(graph.graph_time(), told);
        goes_on_and_replays(&mut graph).await;
        assert_eq!(graph.graph_time(), told);
    }
}

#[tokio::test(start_paused = true)]
async fn c8_a_clock_that_went_forward_is_followed() {
    for steps_behind in [0, 1, 3] {
        let clock = HostClock::new();
        let mut graph = Logged::line_with(steps_behind, clock.options()).await;
        clock.says(BEGIN + HOUR);
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let later = BEGIN + 2 * HOUR;
        clock
            .says_after_a_crash(later, &mut graph, steps_behind)
            .await;
        assert_eq!(graph.graph_time(), later);
        goes_on_and_replays(&mut graph).await;
    }
}

/// The process in the middle has the early clock too, and what it writes does not take the time
/// back.
#[tokio::test(start_paused = true)]
async fn c8_the_time_is_not_lost_over_three_processes() {
    for steps_behind in [0, 1, 3] {
        let clock = HostClock::new();
        let mut graph = Logged::line_with(steps_behind, clock.options()).await;
        clock.says(BEGIN + HOUR);
        let told = graph.graph_time();
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let before = graph.disk.writes();
        clock
            .says_after_a_crash(BEGIN, &mut graph, steps_behind)
            .await;
        // Its line has had no turn yet. It ends with its first write.
        graph.disk.crash_after_write(1);
        quiet().await;
        assert!(graph.disk.crashed());
        assert_eq!(graph.disk.writes(), before + 1);
        clock
            .says_after_a_crash(BEGIN, &mut graph, steps_behind)
            .await;
        assert!(graph.graph_time() >= told);
        goes_on_and_replays(&mut graph).await;
    }
}

/// The second push is on the line before the clock goes on, and the line takes it after that.
#[tokio::test(start_paused = true)]
async fn c8_a_write_has_the_time_at_which_the_line_takes_it() {
    let clock = HostClock::new();
    let mut graph = Logged::line_with(3, clock.options()).await;
    // No step comes after the two pushes.
    graph.host.stop("big-orders").await;
    graph.is_stored().await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_write();
    let pushes = graph.pushes_beside(["o1", "o2"]);
    held.entered().await.expect("the first push");
    quiet().await;
    assert_eq!(graph.now().not_stored, 2);
    clock.says(BEGIN + HOUR);
    let told = graph.graph_time();
    held.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(graph.disk.writes(), before + 2);
    clock.says_after_a_crash(BEGIN, &mut graph, 3).await;
    assert!(graph.graph_time() >= told);
    goes_on_and_replays(&mut graph).await;
}

// ---- L1, L3, L4: the whole run on the flow alone

#[tokio::test(start_paused = true)]
async fn l1_l3_l4_a_recorded_run_with_a_crash_replays() {
    for steps_behind in [0, 1, 3] {
        for (at, keeps_it) in (1..=8).flat_map(|at| [(at, false), (at, true)]) {
            let mut graph = Logged::line(steps_behind).await;
            graph.source("returns", 100).await;
            graph.reads::<ScriptedReaction>("audit", "returns").await;
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            match keeps_it {
                true => graph.disk.crash_after_write(at),
                false => graph.disk.crash_at_write(at),
            }
            for order in ["o2", "o3", "o4"] {
                let _ = graph.host.push(order).await;
            }
            quiet().await;
            graph.ends().await;
            graph.forgets("audit");
            let plan = Host::plan::<ScriptedReaction>("new", 1, &json!({}), |plan| {
                plan.start = Start::Empty;
            });
            graph.host.plans_a::<ScriptedReaction>(plan, json!({}));
            // The places are others than before.
            graph.host.plans.reverse();
            let input = graph.host.input("new", "returns");
            graph.host.inputs.push(input);
            graph.next_process(steps_behind).await;
            let names = ["orders", "big-orders", "email", "returns", "new"];
            graph.all_go_on(&names).await;
            graph.host.push("o5").await.expect("a push");
            graph.host.stop("email").await;
            graph.is_stored().await;
            let kinds = replays(&mut graph.host, &names);
            for kind in ["Began", "Stored", "Accepted", "Create", "Process"] {
                assert!(kinds.contains(kind), "{kinds:?}");
            }
        }
    }
}

// ---- P10, LG2 to LG5: a component of the definition that has no plan

/// Every row of the component in the log.
type Rows = Vec<(LogPart, Vec<u8>, Vec<u8>)>;

impl Logged {
    async fn all_rows(&self, name: &str) -> Rows {
        let log = &self.written.log;
        let of_the_flow = log.scan(&LogPart::Flow, &[], None, 1000).await;
        let its = id(name).as_uuid().as_bytes().to_vec();
        let mut rows = of_the_flow.expect("a scan");
        rows.retain(|(key, _)| key.get(1..).is_some_and(|key| key.starts_with(&its)));
        let rows = rows.into_iter();
        let mut all: Rows = rows.map(|(key, row)| (LogPart::Flow, key, row)).collect();
        let part = rows_of(name);
        let rows = log.scan(&part, &[], None, 1000).await.expect("a scan");
        let rows = rows.into_iter();
        all.extend(rows.map(|(key, row)| (part.clone(), key, row)));
        all
    }

    /// The process ends, and the next one has no plan for these.
    async fn crashes_without(&mut self, names: &[&str], steps_behind: usize) {
        self.host.without_a_plan = names.iter().map(|name| id(name)).collect();
        self.crashes(steps_behind).await;
        self.host.without_a_plan.clear();
    }

    /// The plan that the host has now for the component is there.
    pub async fn plan_comes(&mut self, name: &str) -> Result<(), RunnerError> {
        self.is_stored().await;
        let plan = self.host.plan_of(name).clone();
        let done = self.host.runner.gets_its_plan(plan);
        self.is_stored().await;
        done
    }

    fn not_connected(&self) -> Vec<Input> {
        let inputs = self.host.runner.inputs_not_connected();
        inputs.expect("the runner works")
    }
}

/// `email` has two orders to read in the buffer of `big-orders`, which has no plan now.
async fn stock_without_a_plan(steps_behind: usize) -> Logged {
    let mut graph = stock(steps_behind).await;
    for order in ["o1", "o2"] {
        graph.host.push(order).await.expect("a push");
    }
    graph.is_stored().await;
    let its_data = |rows: Rows| -> Rows {
        let is_state = |part: &LogPart, key: &[u8]| *part == LogPart::Flow && key[0] == COMPONENT;
        let rows = rows.into_iter();
        rows.filter(|(part, key, _)| !is_state(part, key)).collect()
    };
    let before = its_data(graph.all_rows("big-orders").await);
    graph.crashes_without(&["big-orders"], steps_behind).await;
    assert!(!erases(&graph.first_write(), "big-orders"));
    // S1: only its state says that it does not work any more, as for every component.
    assert_eq!(its_data(graph.all_rows("big-orders").await), before);
    assert!(graph.not_connected().is_empty());
    graph
}

/// The orders that `email` got, with the counts that say that no step was lost.
fn counted<const N: usize>(orders: [&str; N]) -> Vec<(String, Option<f64>, Option<f64>)> {
    let orders = orders.into_iter().zip(1_u8..);
    let orders = orders.map(|(order, n)| (order.to_owned(), Some(n.into()), Some(n.into())));
    orders.collect()
}

#[tokio::test(start_paused = true)]
async fn lg2_a_component_without_a_plan_keeps_its_data() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock_without_a_plan(steps_behind).await;
        graph.all_go_on(&["orders", "email"]).await;
        assert_eq!(graph.counts(), counted(["o1", "o2"]));
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        // `o3` waits for `big-orders`, and `email` has nothing more to read.
        let ports = |name| graph.host.runner.ports_of(&id(name)).expect("the ports");
        assert_eq!(ports("orders").outputs[0].held, 1);
        assert_eq!(ports("big-orders").inputs[0].position, Some(2));
        assert_eq!(ports("big-orders").outputs[0].sent, 2);
        assert_eq!(graph.counts(), counted(["o1", "o2"]));
        let kinds = replays(&mut graph.host, &["orders", "big-orders", "email"]);
        assert!(!kinds.contains("Restart"), "{kinds:?}");
        graph.host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn lg2_lg4_the_plan_comes_and_the_component_goes_on() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        // What a host sees is as if the plan had been there at the beginning.
        let mut with_plan = stock(steps_behind).await;
        for order in ["o1", "o2"] {
            with_plan.host.push(order).await.expect("a push");
        }
        with_plan.is_stored().await;
        // A place holder has the first place in the flow.
        with_plan.host.plans.swap(0, 1);
        with_plan.crashes(steps_behind).await;
        let mut graph = stock_without_a_plan(steps_behind).await;
        let rows = with_plan.all_rows("big-orders").await;
        assert_eq!(graph.all_rows("big-orders").await, rows);
        assert_eq!(
            graph
                .host
                .runner
                .flow_of(&id("big-orders"))
                .expect("it is there")
                .doing,
            Doing::Stopped
        );
        graph.plan_comes("big-orders").await.expect("its plan");
        assert_eq!(graph.seen(&names), with_plan.seen(&names));

        let mut graph = stock_without_a_plan(steps_behind).await;
        graph.all_go_on(&["orders", "email"]).await;
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        graph.plan_comes("big-orders").await.expect("its plan");
        graph.all_go_on(&["big-orders"]).await;
        graph.host.push("o4").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.counts(), counted(["o1", "o2", "o3", "o4"]));
        let places = graph.places("email");
        let epoch = places[0].0;
        assert_eq!(places, [1, 2, 3, 4].map(|number| (epoch, number)));
        let kinds = replays(&mut graph.host, &names);
        assert!(!kinds.contains("Restart"), "{kinds:?}");
        // C10: the sender of its notices goes on too.
        sleep(2 * HOUR).await;
        graph.is_stored().await;
        assert_eq!(graph.host.received("email").len(), 8);
        graph.host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn lg2_a_third_process_without_the_plan_keeps_it_too() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock_without_a_plan(steps_behind).await;
        let before = graph.all_rows("big-orders").await;
        graph.crashes_without(&["big-orders"], steps_behind).await;
        assert_eq!(graph.all_rows("big-orders").await, before);
        graph.all_go_on(&["orders"]).await;
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.all_rows("big-orders").await, before);

        graph.crashes(steps_behind).await;
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        assert_eq!(graph.counts(), counted(["o1", "o2", "o3"]));
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

#[tokio::test(start_paused = true)]
async fn l4_a_crash_at_each_write_with_a_place_holder_leaves_an_earlier_moment() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        for keeps_it in [false, true] {
            let mut crashes = 0;
            for at in 1.. {
                let mut graph = stock_alone(steps_behind, Options::default()).await;
                graph.reads::<ScriptedReaction>("email", "big-orders").await;
                match keeps_it {
                    true => graph.disk.crash_after_write(at),
                    false => graph.disk.crash_at_write(at),
                }
                let mut accepted = Vec::new();
                for order in ["o1", "o2", "o3"] {
                    if graph.host.push(order).await.is_ok() {
                        accepted.push(order);
                    }
                    quiet().await;
                }
                if !graph.disk.crashed() {
                    break;
                }
                crashes += 1;
                graph.crashes_without(&["big-orders"], steps_behind).await;
                let has = kept(&*graph.written.log, "big-orders").await;
                assert_eq!(has.count.unwrap_or(0), has.indexed as i64);
                assert_eq!(has.notices.len() as isize, has.indexed);
                graph.all_go_on(&["orders", "email"]).await;
                graph.host.push("between").await.expect("a push");
                graph.is_stored().await;
                is_whole(&graph);
                graph.plan_comes("big-orders").await.expect("its plan");
                graph.all_go_on(&["big-orders"]).await;
                graph.host.push("last").await.expect("a push");
                graph.is_stored().await;
                is_whole(&graph);
                let received = graph.host.received("email");
                let came = |order: &str| received.iter().any(|it| it == order);
                assert!(accepted.into_iter().all(came));
                assert_eq!(received[received.len() - 2..], ["between", "last"]);
                replays(&mut graph.host, &names);
            }
            assert_eq!(crashes, 9, "{steps_behind} {keeps_it}");
        }
    }
}

/// `big-orders` has no plan, `o1` waits in its buffer, and the plan that comes has one more OUT
/// port.
async fn with_another_port_to_come(steps_behind: usize) -> Logged {
    let mut graph = Logged::line(steps_behind).await;
    graph.host.stop("email").await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph.crashes_without(&["big-orders"], steps_behind).await;
    with_outputs(&mut graph, &["out", "more"]);
    graph
}

#[tokio::test(start_paused = true)]
async fn g6_a_plan_with_other_ports_begins_again() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        for has_an_object in [false, true] {
            let mut graph = with_another_port_to_come(steps_behind).await;
            graph.goes_on("orders").await;
            if has_an_object {
                graph.is_built_again("email").await;
            }
            graph.plan_comes("big-orders").await.expect("its plan");
            let log = graph.written.log.clone();
            assert_eq!(of_the_flow(&*log, RECORD, "big-orders").await, 0);
            graph.goes_on("big-orders").await;
            assert_eq!(of_the_flow(&*log, BUFFER, "big-orders").await, 2);
            match has_an_object {
                true => graph.host.start("email").await,
                false => graph.goes_on("email").await,
            }
            graph.is_stored().await;
            // B7: `email` began again, and `o1` was of the life before.
            assert!(graph.host.received("email").is_empty());
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2"]);
            graph.crashes(steps_behind).await;
            graph.all_go_on(&names).await;
            graph.host.push("o3").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2", "o3"]);
            replays(&mut graph.host, &names);
        }
    }
}

/// `email` works on what `big-orders` left. It has to rest first, and a refusal changes nothing.
#[tokio::test(start_paused = true)]
async fn g6_a_plan_with_other_ports_waits_for_a_reader_that_works() {
    for steps_behind in [0, 1, 3] {
        let mut graph = with_another_port_to_come(steps_behind).await;
        graph.all_go_on(&["orders", "email"]).await;
        let before = graph.disk.writes();
        let refused = graph.plan_comes("big-orders").await;
        assert!(matches!(refused, Err(RunnerError::ReaderHasRun(_))));
        // `email` reads a port that this plan does not have.
        with_outputs(&mut graph, &["more"]);
        let refused = graph.plan_comes("big-orders").await;
        assert!(
            matches!(&refused, Err(RunnerError::NoSuchPort { port, .. }) if port == "out"),
            "{refused:?}"
        );
        assert_eq!(graph.disk.writes(), before);
        assert_eq!(graph.host.received("email"), ["o1"]);

        graph.host.stop("email").await;
        with_outputs(&mut graph, &["out", "more"]);
        graph.plan_comes("big-orders").await.expect("its plan");
        graph.goes_on("big-orders").await;
        graph.host.start("email").await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o2"]);
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

/// What `audit` has of `big-orders`, which has no plan. `email` has its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audit {
    WasErased,
    IsNew,
    HasData,
}

/// As [`with_another_port_to_come`], and `audit` reads `big-orders` too, after `email`.
async fn with_two_readers_and_another_port_to_come(steps_behind: usize, audit: Audit) -> Logged {
    let mut graph = Logged::line(steps_behind).await;
    if audit != Audit::IsNew {
        graph.reads::<ScriptedReaction>("audit", "big-orders").await;
        graph.host.stop("audit").await;
        graph.is_stored().await;
    }
    graph.host.stop("email").await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph.crashes_without(&["big-orders"], steps_behind).await;
    with_outputs(&mut graph, &["out", "more"]);
    match audit {
        Audit::WasErased => graph.host.leaves_without_an_object("audit"),
        Audit::IsNew => {
            graph.host.add::<ScriptedReaction>("audit", 1);
            graph.is_stored().await;
            graph.host.connect("audit", "big-orders");
        }
        Audit::HasData => {}
    }
    graph.is_stored().await;
    graph
}

/// `email` gives up what it has before `audit` is looked at, which can have nothing.
#[tokio::test(start_paused = true)]
async fn g6_a_plan_with_other_ports_comes_to_an_end_for_each_of_two_readers() {
    let names = ["orders", "big-orders", "email", "audit"];
    for steps_behind in [0, 1, 3] {
        for audit in [Audit::WasErased, Audit::IsNew, Audit::HasData] {
            let mut graph = with_two_readers_and_another_port_to_come(steps_behind, audit).await;
            graph.goes_on("orders").await;
            graph.is_built_again("email").await;
            let has = |graph: &Logged, name: &str| {
                let (mut flow, ports) = graph.seen(&[name]).remove(0);
                // `big-orders` begins again, so each reader waits for its object.
                flow.senders_without_an_object.clear();
                (flow, ports)
            };
            let of_audit = has(&graph, "audit");
            let done = graph.plan_comes("big-orders").await;
            assert!(done.is_ok(), "{steps_behind} {audit:?}: {done:?}");
            match audit {
                Audit::HasData => assert_eq!(has(&graph, "audit").1.inputs[0].position, None),
                _ => assert_eq!(has(&graph, "audit"), of_audit, "{audit:?}"),
            }
            assert_eq!(has(&graph, "email").1.inputs[0].position, None);
            graph.goes_on("big-orders").await;
            graph.host.start("email").await;
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            // B7: `o1` was of the life before.
            assert_eq!(graph.host.received("email"), ["o2"], "{audit:?}");
            graph.goes_on("audit").await;
            graph.host.push("o3").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2", "o3"]);
            assert_eq!(graph.host.received("audit"), ["o3"], "{audit:?}");
            graph.crashes(steps_behind).await;
            graph.all_go_on(&names).await;
            graph.host.push("o4").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2", "o3", "o4"]);
            assert_eq!(graph.host.received("audit"), ["o3", "o4"]);
            replays(&mut graph.host, &names);
        }
    }
}

/// `audit` works on what `big-orders` left. `email` is looked at before it, and has its data still.
#[tokio::test(start_paused = true)]
async fn g6_a_plan_that_one_reader_refuses_takes_nothing_from_another() {
    for steps_behind in [0, 1, 3] {
        let audit = Audit::HasData;
        let mut graph = with_two_readers_and_another_port_to_come(steps_behind, audit).await;
        graph.all_go_on(&["orders", "audit"]).await;
        let of_email = graph.all_rows("email").await;
        let before = (graph.disk.writes(), graph.seen(&["email", "audit"]));
        let refused = graph.plan_comes("big-orders").await;
        assert!(
            matches!(&refused, Err(RunnerError::ReaderHasRun(it)) if it.reader == id("audit")),
            "{refused:?}"
        );
        let after = (graph.disk.writes(), graph.seen(&["email", "audit"]));
        assert_eq!(after, before);
        assert_eq!(graph.all_rows("email").await, of_email);
        graph.all_go_on(&["email"]).await;
        assert_eq!(graph.host.received("email"), ["o1"]);

        for reader in ["email", "audit"] {
            graph.host.stop(reader).await;
            graph.is_stored().await;
        }
        graph.plan_comes("big-orders").await.expect("its plan");
        graph.goes_on("big-orders").await;
        for reader in ["email", "audit"] {
            graph.host.start(reader).await;
        }
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        for reader in ["email", "audit"] {
            assert_eq!(graph.host.received(reader), ["o1", "o2"], "{reader}");
        }
        let names = ["orders", "big-orders", "email", "audit"];
        replays(&mut graph.host, &names);
    }
}

/// LG3: the erasure and the new beginning are one call, and a crash can come between them.
#[tokio::test(start_paused = true)]
async fn l4_a_crash_while_a_place_holder_begins_again_leaves_a_graph_that_goes_on() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        let mut crashes = 0;
        for at in 1.. {
            let mut graph = with_another_port_to_come(steps_behind).await;
            graph.is_stored().await;
            graph.disk.crash_at_write(at);
            let plan = graph.host.plan_of("big-orders").clone();
            let done = graph.host.runner.gets_its_plan(plan);
            done.expect("its plan");
            quiet().await;
            if !graph.disk.crashed() {
                break;
            }
            crashes += 1;
            graph.crashes(steps_behind).await;
            graph.all_go_on(&names).await;
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o2"], "{at}");
            replays(&mut graph.host, &names);
        }
        assert!(crashes > 1, "{crashes}");
    }
}

/// The log has the ports by their names, and the plan has them in another order.
#[tokio::test(start_paused = true)]
async fn lg2_s8_the_ports_of_the_plan_are_found_by_their_names() {
    let names = ["orders", "big-orders", "email", "audit"];
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        with_outputs(&mut graph, &["out", "more"]);
        let plan = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        let audit = Host::plan::<ScriptedReaction>("audit", 1, &json!({}), plan);
        graph.host.plans_a::<ScriptedReaction>(audit, json!({}));
        let input = Input {
            out_port: "more".to_owned(),
            ..graph.host.input("audit", "big-orders")
        };
        graph.host.inputs.push(input);
        graph.crashes(steps_behind).await;
        graph.all_go_on(&names).await;
        graph.host.stop("audit").await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.crashes_without(&["big-orders"], steps_behind).await;
        let size = NonZeroUsize::new(7).expect("a size");
        let plan = graph.host.plan_of("big-orders");
        plan.buffers.insert("more".to_owned(), size);
        graph.plan_comes("big-orders").await.expect("its plan");
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        let ports = graph.host.runner.ports_of(&id("big-orders"));
        let ports = ports.expect("the ports").outputs.into_iter();
        let ports: Vec<_> = ports.map(|it| (it.name, it.size, it.held)).collect();
        assert_eq!(
            ports,
            [("out".to_owned(), 100, 0), ("more".to_owned(), 7, 1)]
        );
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o2"]);
        graph.goes_on("audit").await;
        graph.is_stored().await;
        assert_eq!(graph.host.received("audit"), ["o1", "o2"]);
        let observed = replays_and_counts(&mut graph.host, &names, "Resize");
        assert_eq!(observed, 1);
    }
}

#[tokio::test(start_paused = true)]
async fn lg5_the_switch_is_as_the_plan_says_when_it_comes() {
    for steps_behind in [0, 1, 3] {
        let mut graph = stock_without_a_plan(steps_behind).await;
        assert!(graph.host.flow_of("big-orders").switched_on);
        graph.host.plan_of("big-orders").switched_on = false;
        graph.plan_comes("big-orders").await.expect("its plan");
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        assert!(!graph.host.flow_of("big-orders").switched_on);
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.counts(), counted(["o1", "o2"]));
        graph.host.command("big-orders", Command::Start);
        graph.is_stored().await;
        assert_eq!(graph.counts(), counted(["o1", "o2", "o3"]));
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

/// The definition changed: that comes by the way of a change, and not with the plan.
#[tokio::test(start_paused = true)]
async fn lg2_a_plan_with_another_start_or_window_is_refused_and_changes_nothing() {
    let mut graph = stock_without_a_plan(1).await;
    let before = (graph.disk.writes(), graph.all_rows("big-orders").await);
    let plan = graph.host.plan_of("big-orders").clone();
    for (start, window, what) in [
        (Start::FromInputs, 0, "way to start"),
        (Start::Empty, 20, "window of the join"),
        (
            Start::FromInputs,
            20,
            "way to start and another window of the join",
        ),
    ] {
        let other = graph.host.plan_of("big-orders");
        (other.start, other.reorder_window) = (start, Duration::from_millis(window));
        let refused = graph.plan_comes("big-orders").await;
        assert!(
            matches!(&refused, Err(RunnerError::OtherDefinition { component, differs })
                if component == "big-orders" && *differs == what),
            "{refused:?}"
        );
        let after = (graph.disk.writes(), graph.all_rows("big-orders").await);
        assert_eq!(after, before);
    }
    *graph.host.plan_of("big-orders") = plan;
    graph.plan_comes("big-orders").await.expect("its plan");
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    assert_eq!(graph.counts(), counted(["o1", "o2"]));
}

#[tokio::test(start_paused = true)]
async fn g9_a_place_holder_that_lost_its_place_fails_at_its_first_start() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.source("orders", 2).await;
        graph.reads::<Stock>("big-orders", "orders").await;
        graph.reads::<ScriptedReaction>("email", "big-orders").await;
        graph.crashes_without(&["big-orders"], steps_behind).await;
        graph.all_go_on(&["orders", "email"]).await;
        for order in ["o1", "o2", "o3"] {
            graph.host.push(order).await.expect("a push");
        }
        graph.is_stored().await;
        let told = graph.host.told_behind().await;
        assert!(told.iter().any(|it| it.contains(" lost ")), "{told:?}");
        assert_eq!(graph.host.flow_of("big-orders").doing, Doing::Failed);
        graph.plan_comes("big-orders").await.expect("its plan");
        graph.is_built_again("big-orders").await;
        fails_once(&mut graph, "big-orders").await;
        graph.host.push("o4").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o4"]);
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

#[tokio::test(start_paused = true)]
async fn lg3_a_place_holder_that_is_removed_is_erased() {
    for steps_behind in [0, 1, 3] {
        // One that nobody reads.
        let mut graph = stock_without_a_plan(steps_behind).await;
        graph.crashes_without(&["email"], steps_behind).await;
        graph.all_go_on(&["orders", "big-orders"]).await;
        graph.host.runner.remove(&id("email")).expect("no reader");
        graph.is_stored().await;
        has_nothing(&*graph.written.log, "email").await;
        let gone = graph.host.runner.flow_of(&id("email"));
        assert!(matches!(gone, Err(RunnerError::UnknownComponent(_))));
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        // Its last rows go with the next write, as for each component that is removed.
        let log = graph.written.log.clone();
        for kind in [COMPONENT, READING] {
            assert_eq!(of_the_flow(&*log, kind, "email").await, 0, "{kind}");
        }
        assert_eq!(of_the_flow(&*log, EPOCH, "email").await, 1);
        assert_eq!(kept(&*log, "big-orders").await.count, Some(3));
        replays(&mut graph.host, &["orders", "big-orders"]);

        // One with a reader. `email` is as after the same calls for a component with a plan.
        let mut seen = Vec::new();
        for has_a_plan in [false, true] {
            let mut graph = stock_without_a_plan(steps_behind).await;
            if has_a_plan {
                graph.plan_comes("big-orders").await.expect("its plan");
            }
            graph.all_go_on(&["orders", "email"]).await;
            let refused = graph.host.runner.remove(&id("big-orders"));
            assert!(matches!(refused, Err(RunnerError::HasAReader { .. })));
            assert_eq!(kept(&*graph.written.log, "big-orders").await.count, Some(2));
            graph.host.leaves_without_an_object("big-orders");
            graph.is_stored().await;
            has_nothing(&*graph.written.log, "big-orders").await;
            seen.push((graph.seen(&["email"]), graph.host.received("email")));

            graph.host.stop("email").await;
            graph.is_stored().await;
            graph.host.leaves("email").await;
            graph.is_stored().await;
            let input = graph.host.input("email", "big-orders");
            graph.host.runner.disconnect(&input).expect("erased");
            graph.host.runner.remove(&id("big-orders")).expect("gone");
            graph.is_stored().await;
            graph.host.push("o3").await.expect("a push");
            graph.is_stored().await;
            let log = graph.written.log.clone();
            has_nothing(&*log, "big-orders").await;
            for kind in [COMPONENT, BUFFER, RECORD, READING] {
                assert_eq!(of_the_flow(&*log, kind, "big-orders").await, 0, "{kind}");
            }
            replays(&mut graph.host, &["orders", "email"]);
        }
        assert_eq!(seen[0], seen[1]);
    }
}

/// `big-orders` names its ports `out` and `more`, with buffers of these sizes, and has run. The
/// log has `more` before `out`.
pub async fn with_two_outputs(steps_behind: usize, sizes: [usize; 2]) -> Logged {
    let mut graph = Logged::line(steps_behind).await;
    with_outputs(&mut graph, &["out", "more"]);
    with_sizes(graph.host.plan_of("big-orders"), sizes);
    graph.crashes(steps_behind).await;
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph
}

/// The plan says these sizes for the buffers of `out` and `more`.
pub fn with_sizes(plan: &mut ComponentPlan, sizes: [usize; 2]) {
    let sizes = sizes.map(|size| NonZeroUsize::new(size).expect("a size"));
    let ports = ["out", "more"].map(str::to_owned);
    plan.buffers = ports.into_iter().zip(sizes).collect();
}

/// Nothing is kept of `big-orders`, and it has not been built since. So it can get another plan
/// after the one that comes, and then each port is still at its place.
#[tokio::test(start_paused = true)]
async fn lg3_a_port_is_at_its_place_after_another_plan() {
    let names = ["orders", "big-orders", "email"];
    for steps_behind in [0, 1, 3] {
        {
            let mut graph = with_two_outputs(steps_behind, [100, 100]).await;
            graph.leaves_the_graph("big-orders").await;
            graph.ends().await;
            graph.host.without_a_plan.insert(id("big-orders"));
            let begun = graph.tries_next(steps_behind, at_begin()).await;
            begun.expect("the graph begins");
            graph.host.without_a_plan.clear();
            graph.plan_comes("big-orders").await.expect("its plan");

            let labels = json!({ "labelMappings": { "Order": "Big" } });
            let plan = graph.host.plan_of("big-orders");
            let of_out = vec![transform("relabel", labels)];
            plan.transforms.insert("out".to_owned(), of_out);
            let plan = plan.clone();
            graph.host.runner.replan(plan).expect("another plan");
            let wrong = |_: &Record| orders(["wrong"]);
            graph.host.script("big-orders").sends("more", wrong);
            graph.all_go_on(&names).await;
            graph.host.push("o2").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("email"), ["o1", "o2"]);
            let last = graph.host.script("email").records().pop();
            let last = last.expect("a record");
            let label = last.changes()[0].item().and_then(Item::label);
            assert_eq!(label, Some("Big"));

            // The log finds the names of the ports again when a component comes.
            graph.host.stop("email").await;
            graph.reads::<ScriptedReaction>("audit", "orders").await;
            graph.host.push("o3").await.expect("a push");
            graph.is_stored().await;
            graph.crashes(steps_behind).await;
            graph.all_go_on(&names).await;
            assert_eq!(graph.host.received("email"), ["o1", "o2", "o3"]);
            replays(&mut graph.host, &["orders", "big-orders", "email", "audit"]);
        }
    }
}

/// `big-orders` is in the graph and reads `orders`. It has a port for notices, and no object yet.
async fn adds_one_with_notices(graph: &mut Logged) {
    let settings = json!({ "notices": ["due"] });
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    graph
        .host
        .add_with::<ScriptedModel>("big-orders", 100, settings, empty);
    graph.is_stored().await;
    graph.host.connect("big-orders", "orders");
    graph.is_stored().await;
}

/// `big-orders` has a port for notices. It and `email` were erased, and the process ended before
/// another one of them began. With `is_cut` the store has the erase of `big-orders`, and not that
/// of the sender of its notices, which no host knows of.
async fn erased_with_notices(steps_behind: usize, is_cut: bool, options: Options) -> Logged {
    let mut graph = Logged::new(steps_behind).await;
    graph.source("orders", 100).await;
    adds_one_with_notices(&mut graph).await;
    graph.begins("big-orders").await;
    graph.reads::<ScriptedReaction>("email", "big-orders").await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    for name in ["email", "big-orders"] {
        graph.host.stop(name).await;
        graph.is_stored().await;
    }
    graph.host.leaves("email").await;
    graph.is_stored().await;
    if is_cut {
        graph.disk.crash_at_write(2);
    }
    graph.host.leaves("big-orders").await;
    match is_cut {
        true => quiet().await,
        false => graph.is_stored().await,
    }
    assert_eq!(graph.disk.crashed(), is_cut);
    graph.ends().await;
    let begun = graph.tries_next(steps_behind, options).await;
    begun.expect("the graph begins");
    graph.is_stored().await;
    graph
}

/// How far the store may be behind, and whether the erase was cut.
fn all_erases() -> impl Iterator<Item = (usize, bool)> {
    let steps = [0, 1, 3].into_iter();
    steps.flat_map(|steps| [false, true].map(|is_cut| (steps, is_cut)))
}

#[tokio::test(start_paused = true)]
async fn lg3_a_component_with_notices_that_was_erased_gets_another_plan() {
    let names = ["orders", "big-orders", "email"];
    for (steps_behind, is_cut) in all_erases() {
        let mut graph = erased_with_notices(steps_behind, is_cut, at_begin()).await;
        let mut plan = graph.host.plan_of("big-orders").clone();
        let size = NonZeroUsize::new(7).expect("a size");
        plan.buffers.insert("out".to_owned(), size);
        *graph.host.plan_of("big-orders") = plan.clone();
        let done = graph.host.runner.replan(plan);
        assert!(done.is_ok(), "{steps_behind} {is_cut}: {done:?}");
        graph.is_stored().await;
        graph.all_go_on(&names).await;
        let ports = graph.host.runner.ports_of(&id("big-orders"));
        assert_eq!(ports.expect("the ports").outputs[0].size, 7);
        let model = graph.host.script("big-orders");
        model.notify("due", "look", MINUTE);
        graph.host.push("o2").await.expect("a push");
        sleep(MINUTE).await;
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o2", "look"]);
        graph.crashes(steps_behind).await;
        graph.all_go_on(&names).await;
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o2", "look", "o3"]);
        replays(&mut graph.host, &names);
    }
}

#[tokio::test(start_paused = true)]
async fn lg3_a_component_with_notices_that_was_erased_is_removed() {
    for (steps_behind, is_cut) in all_erases() {
        let mut graph = erased_with_notices(steps_behind, is_cut, at_begin()).await;
        let big_orders = id("big-orders");
        let refused = graph.host.runner.remove(&big_orders);
        assert!(matches!(refused, Err(RunnerError::HasAReader { .. })));
        let input = graph.host.input("email", "big-orders");
        let gone = graph.host.runner.disconnect(&input);
        gone.expect("`email` has nothing");
        let done = graph.host.runner.remove(&big_orders);
        assert!(done.is_ok(), "{steps_behind} {is_cut}: {done:?}");
        graph.is_stored().await;
        let gone = graph.host.runner.flow_of(&big_orders);
        assert!(matches!(gone, Err(RunnerError::UnknownComponent(_))));
        graph.all_go_on(&["orders"]).await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        let log = graph.written.log.clone();
        has_nothing(&*log, "big-orders").await;
        for kind in [COMPONENT, BUFFER, RECORD, READING] {
            assert_eq!(of_the_flow(&*log, kind, "big-orders").await, 0, "{kind}");
        }

        // Another one can come under its id.
        graph.forgets("big-orders");
        adds_one_with_notices(&mut graph).await;
        graph.host.connect("email", "big-orders");
        graph.begins("big-orders").await;
        graph.all_go_on(&["email"]).await;
        graph.host.push("o3").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1", "o3"]);
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

/// The process ended in the first beginning of `big-orders`. The store has that of the sender of its
/// notices alone, and nothing was erased.
#[tokio::test(start_paused = true)]
async fn lg3_a_component_whose_first_beginning_was_cut_gets_another_plan_or_goes() {
    for steps_behind in [0, 1, 3] {
        for removes in [false, true] {
            let mut graph = Logged::new(steps_behind).await;
            graph.source("orders", 100).await;
            adds_one_with_notices(&mut graph).await;
            graph.disk.crash_at_write(2);
            graph.host.build("big-orders", false);
            quiet().await;
            assert!(graph.disk.crashed());
            graph.crashes(steps_behind).await;
            let runner = graph.host.runner.clone();
            if removes {
                let done = runner.remove(&id("big-orders"));
                assert!(done.is_ok(), "{steps_behind}: {done:?}");
                graph.forgets("big-orders");
                graph.is_stored().await;
                graph.all_go_on(&["orders"]).await;
                has_nothing(&*graph.written.log.clone(), "big-orders").await;
                continue;
            }
            let plan = graph.host.plan_of("big-orders");
            plan.buffers.clear();
            let plan = plan.clone();
            let done = runner.replan(plan);
            assert!(done.is_ok(), "{steps_behind}: {done:?}");
            graph.is_stored().await;
            graph.all_go_on(&["orders", "big-orders"]).await;
            graph.host.push("o1").await.expect("a push");
            graph.is_stored().await;
            assert_eq!(graph.host.received("big-orders"), ["o1"]);
            replays(&mut graph.host, &["orders", "big-orders"]);
        }
    }
}

/// Each answer of this watcher asks the runner when it goes.
#[derive(Clone, Default)]
struct AsksAtItsEnd {
    runner: Arc<OnceLock<Weak<Runner>>>,
    /// Whether the runner answered, for each one that went.
    answered: Arc<Mutex<Vec<bool>>>,
}

struct OfOne(AsksAtItsEnd);

impl Watcher for AsksAtItsEnd {
    fn watches(&self, _: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        Some(Arc::new(OfOne(self.clone())))
    }
}

impl ComponentWatcher for OfOne {
    fn sees(&self, _: Moment<'_>) {}
}

impl Drop for OfOne {
    /// It asks on another thread, so that a lock that is held here is seen, and not waited for.
    fn drop(&mut self) {
        let Some(runner) = self.0.runner.get().and_then(Weak::upgrade) else {
            return;
        };
        let (answers, answer) = mpsc::channel();
        std::thread::spawn(move || answers.send(runner.flow_of(&id("orders")).is_ok()));
        let answer = answer.recv_timeout(Duration::from_secs(1));
        self.0.answered.lock_recover().push(answer == Ok(true));
    }
}

#[tokio::test(start_paused = true)]
async fn lg3_the_answer_for_an_erased_component_with_notices_goes_without_the_lock() {
    for removes in [false, true] {
        let asks = AsksAtItsEnd::default();
        let options = Options {
            watcher: Some(Arc::new(asks.clone())),
            ..at_begin()
        };
        let mut graph = erased_with_notices(0, false, options).await;
        let runner = graph.host.runner.clone();
        asks.runner.set(Arc::downgrade(&runner)).expect("once");
        let done = if removes {
            let input = graph.host.input("email", "big-orders");
            runner.disconnect(&input).expect("`email` has nothing");
            runner.remove(&id("big-orders"))
        } else {
            let mut plan = graph.host.plan_of("big-orders").clone();
            plan.buffers.clear();
            runner.replan(plan)
        };
        graph.is_stored().await;
        assert_eq!(*asks.answered.lock_recover(), [true], "{removes}");
        done.expect("another plan, or none");
    }
}

// ---- L2: a call that is answered with `Ok` is carried out, also beside one that waits

/// `big-orders` had an object that never ran, and has none now. So the log has its beginning, and
/// another plan waits for the erase of that.
async fn with_one_that_never_ran(start: Start) -> Logged {
    let mut graph = Logged::new(0).await;
    graph.source("orders", 100).await;
    let starts = |plan: &mut ComponentPlan| plan.start = start;
    graph
        .host
        .add_with::<ScriptedModel>("big-orders", 100, json!({}), starts);
    graph.is_stored().await;
    graph.host.connect("big-orders", "orders");
    graph.is_stored().await;
    graph.host.build("big-orders", false);
    graph.is_stored().await;
    graph.host.object_gone("big-orders").expect("gone");
    graph.is_stored().await;
    graph
}

/// It gets a smaller buffer and this way to start.
fn replans(graph: &mut Logged, start: Start) {
    let plan = graph.host.plan_of("big-orders");
    plan.start = start;
    plan.buffers.clear();
    let size = NonZeroUsize::new(7).expect("a size");
    plan.buffers.insert("out".to_owned(), size);
    let plan = plan.clone();
    graph.host.runner.replan(plan).expect("another plan");
    assert!(graph.now().call_waits);
}

#[tokio::test(start_paused = true)]
async fn l2_a_name_that_comes_while_a_plan_waits_for_the_store_stays() {
    // `orders` shows the names of its readers.
    let name = |graph: &Logged| {
        let readers = graph.host.runner.readers(&id("orders"), "out");
        readers.expect("a port")[0].name.to_string()
    };
    for has_no_plan in [true, false] {
        let mut graph = match has_no_plan {
            true => with_another_port_to_come(0).await,
            false => with_one_that_never_ran(Start::Empty).await,
        };
        let held = graph.disk.hold_write();
        if has_no_plan {
            let plan = graph.host.plan_of("big-orders").clone();
            graph.host.runner.gets_its_plan(plan).expect("its plan");
            assert!(graph.now().call_waits);
        } else {
            replans(&mut graph, Start::Empty);
        }
        for new in ["large", "huge"] {
            let renamed = graph.host.runner.renamed(&id("big-orders"), new);
            renamed.expect("a name");
            assert_eq!(name(&graph), new);
        }
        held.release();
        graph.is_stored().await;
        assert_eq!(name(&graph), "huge", "{has_no_plan}");
        let ports = graph.host.runner.ports_of(&id("big-orders"));
        let outputs = ports.expect("the ports").outputs;
        let came = (outputs.len(), outputs[0].size);
        assert_eq!(came, if has_no_plan { (2, 100) } else { (1, 7) });
    }
}

/// `big-orders` names `away` and then `history` while its other plan waits. So `history` cannot be
/// removed, also by a call that came in that time.
#[tokio::test(start_paused = true)]
async fn l2_b3_a_provider_that_is_named_while_a_plan_waits_for_the_store_stays() {
    for before in [Start::FromMissingProvider, Start::Empty] {
        let mut graph = with_one_that_never_ran(before.clone()).await;
        graph.host.script("history").provide(orders(["h1"]));
        for provider in ["away", "history"] {
            graph.host.add::<ScriptedBootstrapProvider>(provider, 1);
            graph.is_stored().await;
        }
        let runner = graph.host.runner.clone();
        let held = graph.disk.hold_write();
        replans(&mut graph, Start::FromMissingProvider);
        for provider in ["away", "history"] {
            let named = runner.names_provider(&id("big-orders"), Some(id(provider)));
            assert!(named.is_ok(), "{before:?}: {named:?}");
        }
        let removes = runner.with_room((), |runner, ()| runner.remove(&id("history")));
        let mut removes = Box::pin(removes);
        assert!(waits(&mut removes).await);
        held.release();
        let refused = removes.await;
        let is_named = matches!(refused, Err(RunnerError::GivesStartingData { .. }));
        assert!(is_named, "{before:?}: {refused:?}");
        graph.is_stored().await;
        runner.remove(&id("away")).expect("nobody names it");
        for name in ["history", "big-orders"] {
            graph.begins(name).await;
        }
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("big-orders"), ["h1", "o1"]);
    }
}

/// B3: the plan that waits starts empty, so it names no provider.
#[tokio::test(start_paused = true)]
async fn l2_b3_no_provider_is_named_for_a_plan_that_waits_and_starts_empty() {
    let mut graph = with_one_that_never_ran(Start::FromMissingProvider).await;
    graph.host.add::<ScriptedBootstrapProvider>("history", 1);
    graph.is_stored().await;
    let held = graph.disk.hold_write();
    replans(&mut graph, Start::Empty);
    let refused = graph
        .host
        .runner
        .names_provider(&id("big-orders"), Some(id("history")));
    assert!(
        matches!(refused, Err(RunnerError::StartsWithoutProvider(_))),
        "{refused:?}"
    );
    held.release();
    graph.is_stored().await;
    graph.begins("big-orders").await;
}

/// `history` has no plan. Its removal was taken, and waits for the erase of it.
#[tokio::test(start_paused = true)]
async fn l2_b3_a_provider_whose_removal_waits_for_the_store_is_gone_already() {
    let mut graph = with_one_that_never_ran(Start::FromMissingProvider).await;
    graph.provider(orders(["h1"])).await;
    graph.crashes_without(&["history"], 0).await;
    graph.goes_on("orders").await;
    graph.is_built_again("big-orders").await;
    let runner = graph.host.runner.clone();
    let history = id("history");
    let held = graph.disk.hold_write();
    runner.remove(&history).expect("removed");
    assert!(runner.flow_of(&history).is_ok(), "it does not wait");
    for is_gone in [false, true] {
        if is_gone {
            held.release();
            graph.is_stored().await;
            assert!(runner.flow_of(&history).is_err());
        }
        let refused = runner.names_provider(&id("big-orders"), Some(history.clone()));
        assert!(
            matches!(&refused, Err(RunnerError::UnknownComponent(it)) if *it == history),
            "{is_gone}: {refused:?}"
        );
    }
    let waits = graph.host.try_start("big-orders", StartedBy::Person).await;
    assert!(matches!(waits, Err(RunnerError::WaitsForProvider(_))));
    graph.host.push("o1").await.expect("the graph works");
}

/// S8: another plan is compared with the plan that the component has, and not with the sizes of
/// the log, as when it had that plan from the beginning of the process.
#[tokio::test(start_paused = true)]
async fn lg2_s8_another_plan_with_the_same_sizes_changes_nothing_in_the_flow() {
    for (of_the_log, sizes, others) in [
        ([100, 7], [100, 7], [7, 100]),
        ([100, 100], [100, 7], [100, 100]),
    ] {
        for has_a_plan in [true, false] {
            let mut graph = with_two_outputs(1, of_the_log).await;
            graph.leaves_the_graph("big-orders").await;
            graph.ends().await;
            with_sizes(graph.host.plan_of("big-orders"), sizes);
            if !has_a_plan {
                graph.host.without_a_plan.insert(id("big-orders"));
            }
            let begun = graph.tries_next(1, at_begin()).await;
            begun.expect("the graph begins");
            graph.is_stored().await;
            graph.host.without_a_plan.clear();
            if !has_a_plan {
                graph.plan_comes("big-orders").await.expect("its plan");
            }

            let plan = graph.host.plan_of("big-orders").clone();
            let mut other = plan.clone();
            with_sizes(&mut other, others);
            // With other sizes it goes and comes back, and `email` has run.
            let refused = graph.host.runner.replan(other);
            let has_run = matches!(refused, Err(RunnerError::ReaderHasRun(_)));
            assert!(has_run, "{has_a_plan} {others:?}: {refused:?}");
            let taken = graph.host.runner.replan(plan);
            assert!(taken.is_ok(), "{has_a_plan} {sizes:?}: {taken:?}");
            graph.all_go_on(&["orders", "big-orders", "email"]).await;
            let ports = graph.host.runner.ports_of(&id("big-orders"));
            let ports = ports.expect("the ports").outputs.into_iter();
            let ports: Vec<_> = ports.map(|it| (it.name, it.size)).collect();
            let expected = ["out", "more"].map(str::to_owned).into_iter().zip(sizes);
            assert_eq!(ports, expected.collect::<Vec<_>>());
            replays(&mut graph.host, &["orders", "big-orders", "email"]);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn lg5_a_component_without_a_plan_that_the_log_lacks_is_not_in_the_graph() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        let plan = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        let audit = Host::plan::<ScriptedReaction>("audit", 1, &json!({}), plan);
        graph
            .host
            .plans_a::<ScriptedReaction>(audit.clone(), json!({}));
        let input = graph.host.input("audit", "orders");
        graph.host.inputs.push(input.clone());
        graph.crashes_without(&["audit"], steps_behind).await;
        let gone = graph.host.runner.flow_of(&id("audit"));
        assert!(matches!(gone, Err(RunnerError::UnknownComponent(_))));
        assert_eq!(graph.not_connected(), std::slice::from_ref(&input));
        let refused = graph.plan_comes("audit").await;
        assert!(matches!(refused, Err(RunnerError::UnknownComponent(_))));

        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.host.runner.add(audit).expect("a new component");
        graph.is_stored().await;
        graph.host.runner.connect(&input).expect("a connection");
        assert!(graph.not_connected().is_empty());
        graph.begins("audit").await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("audit"), ["o2"]);
        assert_eq!(graph.host.received("email"), ["o1", "o2"]);
        replays(&mut graph.host, &["orders", "big-orders", "email", "audit"]);
    }
}

#[tokio::test(start_paused = true)]
async fn lg5_an_input_that_the_log_lacks_waits_for_the_plan() {
    for steps_behind in [0, 1, 3] {
        // `audit` is new and reads `big-orders`, and `big-orders` gets one more input.
        let mut graph = Logged::line(steps_behind).await;
        graph.source("returns", 100).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        let audit = Host::plan::<ScriptedReaction>("audit", 1, &json!({}), empty);
        graph.host.plans_a::<ScriptedReaction>(audit, json!({}));
        let settings = json!({"inputs": ["in", "returns"]});
        let plan = Host::plan::<ScriptedModel>("big-orders", 100, &settings, empty);
        *graph.host.plan_of("big-orders") = plan;
        graph.host.settings("big-orders", settings);
        let of_audit = graph.host.input("audit", "big-orders");
        let of_returns = Input {
            in_port: "returns".to_owned(),
            ..graph.host.input("big-orders", "returns")
        };
        let new = [of_audit.clone(), of_returns.clone()];
        graph.host.inputs.extend(new.clone());
        graph.crashes_without(&["big-orders"], steps_behind).await;
        assert!(!erases(&graph.first_write(), "big-orders"));
        assert_eq!(graph.not_connected(), new);
        let refused = graph.host.runner.connect(&of_returns);
        assert!(matches!(refused, Err(RunnerError::HasNoPlan(_))));

        graph.plan_comes("big-orders").await.expect("its plan");
        graph.host.runner.connect(&of_audit).expect("a connection");
        assert_eq!(graph.not_connected(), std::slice::from_ref(&of_returns));
        // It has run, so it is erased before it gets another input (LG3).
        let refused = graph.host.runner.connect(&of_returns);
        assert!(matches!(refused, Err(RunnerError::ReaderHasRun(_))));
        graph.is_stored().await;
        graph.host.leaves_without_an_object("big-orders");
        graph.is_stored().await;
        graph.host.runner.connect(&of_returns).expect("erased");
        assert!(graph.not_connected().is_empty());
        let names = ["orders", "returns", "big-orders", "email", "audit"];
        graph.all_go_on(&names).await;
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        let pushed = graph.push_beside("returns", "r1");
        pushed.await.expect("no panic").expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("audit"), ["o2", "r1"]);
        assert_eq!(graph.host.received("email"), ["o1", "o2", "r1"]);
        replays(&mut graph.host, &names);
    }
}

#[tokio::test(start_paused = true)]
async fn l3_a_reaction_without_a_plan_is_a_reaction() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::line(steps_behind).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.crashes_without(&["email"], steps_behind).await;
        graph.all_go_on(&["orders", "big-orders"]).await;
        for order in ["o2", "o3"] {
            graph.host.push(order).await.expect("a push");
        }
        graph.is_stored().await;
        assert_eq!(graph.host.received("email"), ["o1"]);
        let ports = graph.host.runner.ports_of(&id("email"));
        assert_eq!(ports.expect("the ports").inputs[0].position, Some(1));
        graph.plan_comes("email").await.expect("its plan");
        graph.all_go_on(&["email"]).await;
        assert_eq!(graph.host.received("email"), ["o1", "o2", "o3"]);
        // L3: it gets the next one only when the store has it.
        let held = graph.disk.hold_write();
        let push = graph.push_beside("orders", "o4");
        quiet().await;
        assert_eq!(graph.host.received("email").len(), 3);
        held.release();
        push.await.expect("no panic").expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.host.received("email").len(), 4);
        replays(&mut graph.host, &["orders", "big-orders", "email"]);
    }
}

/// B2: `audit` loads from what `big-orders` has, and asks a port of which nobody knows yet that
/// it gives no present state.
#[tokio::test(start_paused = true)]
async fn b2_a_reader_that_loads_from_a_place_holder_goes_on_when_the_plan_comes() {
    for gives_state in [false, true] {
        let mut graph = Logged::line(1).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let settings = match gives_state {
            true => json!({}),
            false => json!({"withoutPresentState": ["out"]}),
        };
        let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
        let plan = Host::plan::<ScriptedModel>("big-orders", 100, &settings, empty);
        *graph.host.plan_of("big-orders") = plan;
        graph.host.settings("big-orders", settings);
        let present = orders(["p1"]);
        graph.host.script("big-orders").present_state(present);
        graph.crashes_without(&["big-orders"], 1).await;
        graph
            .host
            .add_with::<ScriptedReaction>("audit", 1, json!({}), |plan| {
                plan.start = Start::FromInputs;
            });
        graph.is_stored().await;
        // The port of `big-orders` is in the log.
        graph.host.connect("audit", "big-orders");
        graph.begins_beside("audit").await;
        assert_eq!(graph.host.times_ready("audit").await, 0);
        let plan = graph.host.plan_of("big-orders").clone();
        graph.host.runner.gets_its_plan(plan).expect("its plan");
        graph.all_go_on(&["orders", "big-orders", "email"]).await;
        assert_eq!(graph.host.times_ready("audit").await, 1);
        graph.host.push("o2").await.expect("a push");
        graph.is_stored().await;
        let expected: &[&str] = if gives_state { &["p1", "o2"] } else { &["o2"] };
        assert_eq!(graph.host.received("audit"), expected);
        replays(&mut graph.host, &["orders", "big-orders", "email", "audit"]);
    }
}

impl Logged {
    /// The component is Running, and the graph is not idle: it waits for another one.
    async fn begins_beside(&mut self, name: &str) {
        quiet().await;
        self.host.build(name, false);
        quiet().await;
        self.host.start(name).await;
    }
}

#[tokio::test(start_paused = true)]
async fn lg2_a_call_that_needs_the_plan_of_a_place_holder_is_refused() {
    let has_no_plan = |refused: Result<(), RunnerError>| {
        let is_it = matches!(&refused, Err(RunnerError::HasNoPlan(name)) if name == "big-orders");
        assert!(is_it, "{refused:?}");
    };
    let mut graph = stock(1).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    // Objects of the process before, and of another runner.
    let object = graph.host.staged("big-orders");
    graph.host.stop("big-orders").await;
    let works = graph.host.take_object("big-orders");
    graph.is_stored().await;
    let number = works.number();
    graph.crashes_without(&["big-orders"], 1).await;
    let big_orders = id("big-orders");
    let before = (graph.disk.writes(), graph.all_rows("big-orders").await);
    let runner = graph.host.runner.clone();
    let plan = graph.host.plan_of("big-orders").clone();

    has_no_plan(runner.graph_side(&big_orders).map(drop));
    let built = runner.built(&big_orders, object, true, None);
    has_no_plan(built.map(drop).map_err(|refused| refused.error));
    let runs = runner.runs(works, StartedBy::Person);
    has_no_plan(runs.map_err(|refused| refused.error));
    has_no_plan(runner.replan(plan.clone()));
    has_no_plan(runner.prepares(plan, Vec::new()).map(drop));
    has_no_plan(runner.settings_changed(&big_orders, json!({})));
    let another = Input {
        in_port: "another".to_owned(),
        ..graph.host.input("big-orders", "orders")
    };
    has_no_plan(runner.connect(&another));
    let of_no_port = Input {
        out_port: "another".to_owned(),
        ..graph.host.input("email", "big-orders")
    };
    has_no_plan(runner.connect(&of_no_port));

    // The others answer as for a component at rest without an object.
    for refused in [
        runner.stops(&big_orders, StopMode::Drain),
        runner.pauses(&big_orders),
    ] {
        assert!(matches!(refused, Err(RunnerError::DoesNotWork(_))));
    }
    for refused in [
        runner.object_gone(&big_orders, number),
        runner.object_gone_data_stays(&big_orders, number),
    ] {
        assert!(matches!(refused, Err(RunnerError::NotItsObject { .. })));
    }
    let refused = runner.names_provider(&big_orders, None);
    assert!(matches!(
        refused,
        Err(RunnerError::StartsWithoutProvider(_))
    ));
    runner.rests(&big_orders).expect("it rests");
    let readers = runner.readers(&big_orders, "out").expect("the readers");
    assert_eq!(readers.len(), 1);
    runner.renamed(&big_orders, "large").expect("a name");
    let ports = runner.ports_of(&id("email")).expect("the ports");
    assert_eq!(ports.inputs[0].input.sender, big_orders);
    runner.renamed(&big_orders, "big-orders").expect("a name");
    graph.is_stored().await;
    let after = (graph.disk.writes(), graph.all_rows("big-orders").await);
    assert_eq!(after, before);

    // One that has a plan gets no other in this way.
    graph.plan_comes("big-orders").await.expect("its plan");
    let refused = graph.plan_comes("big-orders").await;
    assert!(matches!(refused, Err(RunnerError::HasAPlan(_))));
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    assert_eq!(graph.counts(), counted(["o1"]));
}

/// G3: a switch needs no plan. The component has it when its plan comes, and nothing of it is
/// written while it does not run.
#[tokio::test(start_paused = true)]
async fn lg5_a_place_holder_takes_a_command() {
    for off in [Command::Stop, Command::Drain] {
        let mut graph = stock(1).await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        graph.crashes_without(&["big-orders"], 1).await;
        let big_orders = id("big-orders");
        let writes = graph.disk.writes();
        let runner = graph.host.runner.clone();
        let is_on = || {
            runner
                .flow_of(&big_orders)
                .expect("it is there")
                .switched_on
        };
        for (command, on) in [(off, false), (Command::Start, true), (off, false)] {
            runner.command(&big_orders, command).expect("a command");
            assert_eq!(is_on(), on, "{command:?}");
            let again = runner.command(&big_orders, command);
            let is_there =
                matches!(again, Err(RunnerError::SwitchIsThere { on: it, .. }) if it == on);
            assert!(is_there, "{again:?}");
        }
        assert_eq!(graph.disk.writes(), writes);
    }
}

#[tokio::test(start_paused = true)]
async fn lg5_a_component_with_a_plan_and_without_one_is_refused_and_nothing_is_written() {
    let mut graph = Logged::line(1).await;
    graph.ends().await;
    let before = graph.disk.writes();
    let log = LogOptions {
        log: graph.opens_again().await,
        steps_behind: 1,
    };
    let without = |graph: &mut Logged| {
        let plan = graph.host.plan_of("big-orders").clone();
        WithoutAPlan {
            id: plan.id,
            name: plan.name,
            role: plan.role,
            start: plan.start,
            switched_on: plan.switched_on,
            reorder_window: plan.reorder_window,
        }
    };
    let both = WholeGraph {
        components: graph.host.plans.clone(),
        without_a_plan: vec![without(&mut graph)],
        inputs: graph.host.inputs.clone(),
    };
    let twice = WholeGraph {
        without_a_plan: vec![without(&mut graph), without(&mut graph)],
        ..WholeGraph::default()
    };
    let refused = Runner::logged(Handle::current(), at_begin(), log.clone(), both).await;
    let refused = refused.map(drop);
    assert!(
        matches!(&refused, Err(RunnerError::WithAndWithoutAPlan(it)) if *it == id("big-orders")),
        "{refused:?}"
    );
    let refused = Runner::logged(Handle::current(), at_begin(), log, twice).await;
    let refused = refused.map(drop);
    assert!(matches!(refused, Err(RunnerError::IsThere(_))));
    quiet().await;
    assert_eq!(graph.disk.writes(), before);
    graph.next_process(1).await;
    graph.all_go_on(&["orders", "big-orders", "email"]).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1"]);
}

#[tokio::test(start_paused = true)]
async fn lg5_an_input_waits_no_more_when_a_component_of_it_is_removed() {
    let mut graph = Logged::line(1).await;
    graph.source("returns", 100).await;
    let plan = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    let audit = Host::plan::<ScriptedReaction>("audit", 1, &json!({}), plan);
    graph.host.plans_a::<ScriptedReaction>(audit, json!({}));
    let inputs = [
        graph.host.input("audit", "returns"),
        graph.host.input("audit", "orders"),
    ];
    graph.host.inputs.extend(inputs.clone());
    graph.crashes_without(&["audit"], 1).await;
    assert_eq!(graph.not_connected(), inputs);
    graph.host.leaves_without_an_object("returns");
    graph.is_stored().await;
    graph.host.runner.remove(&id("returns")).expect("no reader");
    assert_eq!(graph.not_connected(), inputs[1..]);
}
