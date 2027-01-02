// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The starting data in a graph with a log (B2 to B5, A14 to A16), and the calls of the
//! controller that erase a component and let it begin again (LG3). A load is one transaction:
//! only its end is a write. `disk` is the script of the store, and `big-orders` is a [`Stock`]
//! where its index and its notices matter.

use std::sync::{
    atomic::{AtomicBool, Ordering::SeqCst},
    Arc,
};

use drasi_contracts::contract::prelude::*;
use drasi_core_types::interface::{GraphLog, GraphWrite, LogChange, LogPart};
use drasi_graph_runner::{
    Command, ComponentPlan, Doing, EndedBy, Failure, Input, Options, RunnerError, Start, StartedBy,
};
use drasi_scripted_components::{
    Hook, Keep, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;

use crate::{
    edges::answer,
    host::{id, orders, quiet, Host},
    logged::{has_ended, Logged},
    one_write::{count_in, deletes, end, kept, key_of, puts, Kept, Stock},
    watch::Seen,
};

const HAS_UP_TO: u8 = 3;
const IN_ERROR: u8 = 4;
const PORT_LOG: u8 = 2;

fn numbered(count: usize) -> Changes {
    let orders = (0..count).map(|n| Change::insert(Node::new("Order", format!("n{n:03}"))));
    orders.collect()
}

/// The part of the log with the rows of a component beside those of the flow.
pub fn rows_of(name: &str) -> LogPart {
    LogPart::Component(id(name))
}

pub fn erases(write: &GraphWrite, name: &str) -> bool {
    let is_it = |change: &LogChange| *change == LogChange::Erase(id(name));
    write.changes.iter().any(is_it)
}

/// The same without a look at the index, which shows what an open session has.
async fn has_no_row(log: &dyn GraphLog, name: &str) {
    let rows = log.scan(&rows_of(name), &[], None, 9).await;
    assert!(rows.expect("a scan").is_empty());
}

/// Nothing of the component is in the store beside the rows of the flow.
pub async fn has_nothing(log: &dyn GraphLog, name: &str) {
    has_no_row(log, name).await;
    assert_eq!(kept(log, name).await, Kept::default());
}

/// Whether the store has this row of `email`, for its IN port.
pub async fn has_error(log: &dyn GraphLog, name: &str) -> bool {
    let error = key_of(IN_ERROR, "in", "");
    let row = log.get(&rows_of(name), &error).await;
    row.expect("a read").is_some()
}

impl Logged {
    /// The component reads the sender, starts in this way, and has an object that does not run.
    async fn is_built_to<C: Component>(&mut self, name: &str, sender: &str, start: Start) {
        quiet().await;
        self.host
            .add_with::<C>(name, 100, json!({}), |plan| plan.start = start);
        quiet().await;
        self.host.connect(name, sender);
        quiet().await;
        self.host.build(name, false);
        quiet().await;
    }

    pub async fn loads<C: Component>(&mut self, name: &str, sender: &str, start: Start) {
        self.is_built_to::<C>(name, sender, start).await;
        self.host.start(name).await;
    }

    /// `orders` with this present state, and `big-orders`, which waits in the first step of its
    /// load. Returns the number of the last write before the load.
    pub async fn stock_loads(&mut self, present: Changes) -> u64 {
        self.host.script("orders").present_state(present);
        self.source("orders", 100).await;
        self.is_built_to::<Stock>("big-orders", "orders", Start::FromInputs)
            .await;
        end().set();
        self.host.start("big-orders").await;
        end().entered().await;
        quiet().await;
        assert_eq!(self.doing("big-orders"), Doing::Loads);
        assert_eq!(self.now().not_stored, 0);
        self.disk.writes()
    }

    pub async fn provider(&mut self, changes: Changes) -> Start {
        quiet().await;
        self.host.script("history").provide(changes);
        self.host.add::<ScriptedBootstrapProvider>("history", 1);
        self.begins("history").await;
        Start::FromProvider(id("history"))
    }

    fn sent_by(&self, name: &str) -> u64 {
        let ports = self.host.runner.ports_of(&id(name));
        ports.expect("the ports").outputs[0].sent
    }
}

// ---- One transaction

/// B2: the steps of a load are in no write, and need no answer of the store.
#[tokio::test(start_paused = true)]
async fn b2_a_load_puts_nothing_on_the_line_before_its_end() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        let before = graph.stock_loads(numbered(250)).await;
        // Each step waits at its end, and the store has everything of the graph then.
        for _ in 0..2 {
            end().set();
            end().release();
            end().entered().await;
            quiet().await;
            assert_eq!(graph.disk.writes(), before);
            assert_eq!(graph.now().not_stored, 0);
            has_no_row(&*graph.written.log, "big-orders").await;
        }
        end().release();
        graph.is_stored().await;
        assert_eq!(graph.disk.writes(), before + 1);

        // With a store that does not answer, a load goes on to its end.
        let mut graph = Logged::new(steps_behind).await;
        graph.source("returns", 100).await;
        graph.host.script("orders").present_state(numbered(250));
        graph.source("orders", 100).await;
        let model = graph.host.script("big-orders");
        let gate = model.hold_step();
        graph
            .loads::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
            .await;
        gate.entered().await.expect("the first step");
        let held = graph.disk.hold_write();
        let push = graph.push_beside("returns", "r1");
        held.entered().await.expect("the push");
        gate.release();
        quiet().await;
        assert_eq!(model.received().len(), 250);
        assert_eq!(model.records().len(), 3);
        held.release();
        answer(push).await.expect("a push");
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        assert_eq!(graph.host.times_ready("big-orders").await, 1);
        graph.host.no_event().await;
    }
}

/// How a load ends before its end.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cut {
    Stop,
    Switch,
    Sender,
}

#[tokio::test(start_paused = true)]
async fn a8_a_load_that_was_given_up_leaves_nothing() {
    for steps_behind in [0, 1, 3] {
        for cut in [Cut::Stop, Cut::Switch, Cut::Sender] {
            let mut graph = Logged::new(steps_behind).await;
            let before = graph.stock_loads(orders(["o1", "o2"])).await;
            match cut {
                Cut::Stop => graph.host.fail("big-orders").await,
                Cut::Switch => graph.host.command("big-orders", Command::Stop),
                Cut::Sender => graph.host.fail("orders").await,
            }
            graph.is_stored().await;
            let writes = graph.since(before);
            assert!(writes.iter().all(|write| write.session.is_none()));
            let rows = rows_of("big-orders");
            assert!(!writes.iter().any(|write| puts(write, &rows, &[])));
            has_nothing(&*graph.written.log, "big-orders").await;

            // The next load begins with nothing, and has each change once.
            match cut {
                Cut::Stop => graph.host.start("big-orders").await,
                Cut::Switch => graph.host.command("big-orders", Command::Start),
                Cut::Sender => graph.host.start("orders").await,
            }
            graph.is_stored().await;
            assert_eq!(graph.doing("big-orders"), Doing::Processes, "{cut:?}");
            let log = graph.opens_again().await;
            let loaded = Kept {
                records: 0,
                ..Kept::after(&["o1", "o2"])
            };
            assert_eq!(kept(&*log, "big-orders").await, loaded, "{cut:?}");
        }
    }
}

/// A8, G10: a load that has all of its data and waits for its place has an open session. A stop
/// ends it, and the object comes back.
#[tokio::test(start_paused = true)]
async fn a8_g10_a_load_that_waits_for_its_place_can_be_given_up() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        let history = graph.provider(orders(["h1", "h2"])).await;
        graph.host.add::<ScriptedSource>("orders", 100);
        graph.loads::<Stock>("big-orders", "orders", history).await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Loads);
        graph.host.stop("big-orders").await;
        assert_eq!(
            graph.host.ended_by("big-orders"),
            EndedBy::Stop(StopMode::Drain)
        );
        has_nothing(&*graph.written.log, "big-orders").await;
        graph.is_stored().await;
        graph.host.start("big-orders").await;
        // Its switch gives the load up too, and the work goes on.
        for command in [Command::Stop, Command::Start] {
            graph.host.command("big-orders", command);
            graph.is_stored().await;
            if command == Command::Stop {
                // The index shows what an open session has, and none is open.
                has_nothing(&*graph.written.log, "big-orders").await;
            }
        }
        assert_eq!(graph.doing("big-orders"), Doing::Loads);
        graph.begins("orders").await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        let loaded = Kept {
            records: 0,
            ..Kept::after(&["h1", "h2"])
        };
        assert_eq!(kept(&*graph.written.log, "big-orders").await, loaded);
        assert_eq!(graph.host.times_ready("big-orders").await, 1);
        graph.host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn b2_a14_the_end_of_a_load_is_one_write() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        let before = graph.stock_loads(orders(["o1", "o2", "o3"])).await;
        let held = graph.disk.hold_write();
        end().release();
        held.entered().await.expect("the end of the load");
        has_no_row(&*graph.written.log, "big-orders").await;
        held.release();
        graph.is_stored().await;
        let writes = graph.since(before);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].session, Some(id("big-orders")));
        let rows = rows_of("big-orders");
        assert!(puts(&writes[0], &rows, &key_of(0, "", "count")));
        assert!(puts(&writes[0], &rows, &key_of(1, "due", "o3")));
        // Its phase and its position.
        assert!(puts(&writes[0], &LogPart::Flow, &[]));
        let log = graph.opens_again().await;
        let loaded = Kept {
            records: 0,
            ..Kept::after(&["o1", "o2", "o3"])
        };
        assert_eq!(kept(&*log, "big-orders").await, loaded);
    }
}

/// B4: the position is in the write of the end, for the reader and for its sender.
#[tokio::test(start_paused = true)]
async fn b4_l4_disk_knows_what_the_starting_data_has() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        let sender = graph.host.script("orders");
        sender.present_state_as_of(7, orders(["o1"]));
        graph.source("orders", 100).await;
        let before = graph.disk.writes();
        graph
            .loads::<Stock>("big-orders", "orders", Start::FromInputs)
            .await;
        graph.is_stored().await;
        let of_the_reader = key_of(HAS_UP_TO, "in", "");
        let of_the_sender = key_of(PORT_LOG, "out", "");
        let writes = graph.since(before);
        let end = writes.last().expect("a write");
        assert!(puts(end, &rows_of("big-orders"), &of_the_reader));
        assert!(puts(end, &rows_of("orders"), &of_the_sender));
        for write in &writes[..writes.len() - 1] {
            assert!(!puts(write, &rows_of("big-orders"), &[]));
            assert!(!puts(write, &rows_of("orders"), &[]));
        }

        // The graph passes over what the data has, and goes on after it.
        for (position, order) in [(7, "o1"), (8, "o2")] {
            let pushed = sender.push_as_of("out", position, orders([order])).await;
            pushed.expect("a push");
        }
        graph.is_stored().await;
        graph.disk.crash_at_write(1);
        let lost = sender.push_as_of("out", 9, orders(["o3"])).await;
        lost.expect_err("the process has ended");
        let log = graph.opens_again().await;
        let has = log.get(&rows_of("big-orders"), &of_the_reader).await;
        // The form of the row, and seven.
        assert_eq!(has.expect("a read"), Some(vec![1, 7]));
        let log_of = log.get(&rows_of("orders"), &of_the_sender).await;
        assert!(log_of.expect("a read").is_some());
        assert_eq!(count_in(&*log, "big-orders", "count").await, Some(2));
    }
}

/// A load of 250 changes is cut after two of its three steps, and loaded again.
#[tokio::test(start_paused = true)]
async fn a16_a_large_load_that_was_cut_leaves_no_row_twice() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.stock_loads(numbered(250)).await;
        end().set();
        end().release();
        end().entered().await;
        graph.host.fail("big-orders").await;
        quiet().await;
        graph.host.start("big-orders").await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        let log = graph.opens_again().await;
        let has = kept(&*log, "big-orders").await;
        assert_eq!((has.count, has.indexed), (Some(250), 250));
        assert_eq!(has.notices.len(), 250);

        // The process ends before the end of the load.
        let mut graph = Logged::new(steps_behind).await;
        graph.stock_loads(numbered(250)).await;
        end().set();
        end().release();
        end().entered().await;
        let log = graph.opens_again().await;
        has_nothing(&*log, "big-orders").await;
    }
}

// ---- A15

#[tokio::test(start_paused = true)]
async fn a15_a_reaction_that_loads_from_its_inputs_waits_for_the_store() {
    let mut graph = Logged::new(9).await;
    graph.host.script("orders").keep(Keep::Last);
    graph.source("orders", 100).await;
    graph
        .is_built_to::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let (one, two) = (graph.disk.hold_write(), graph.disk.hold_write());
    let pushes = graph.pushes_beside(["o1", "o2"]);
    one.entered().await.expect("the first push");
    quiet().await;
    graph.host.start("email").await;
    let sender = graph.host.script("orders");
    let waits = |graph: &Logged| {
        assert_eq!(graph.doing("email"), Doing::Starts);
        assert_eq!(graph.now().waiting, [id("email")]);
        assert_eq!(sender.count(Hook::PresentState), 0);
        let ports = graph.host.runner.ports_of(&id("email"));
        assert_eq!(ports.expect("the ports").inputs[0].position, None);
    };
    waits(&graph);
    one.release();
    two.entered().await.expect("the second push");
    quiet().await;
    waits(&graph);
    two.release();
    pushes.await.expect("pushed");
    graph.is_stored().await;
    assert_eq!(graph.doing("email"), Doing::Processes);
    assert_eq!(sender.count(Hook::PresentState), 1);
    // Its place and the state are of one moment: it gets no push of before a second time.
    let ports = graph.host.runner.ports_of(&id("email"));
    assert_eq!(ports.expect("the ports").inputs[0].position, Some(2));
    graph.host.push("o3").await.expect("a push");
    graph.is_stored().await;
    let records = graph.host.script("email").records();
    let live = records.iter().filter(|record| !record.is_starting_data());
    let live: Vec<_> = live.flat_map(|record| record.changes()).collect();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id(), "o3");
    assert_eq!(graph.host.times_ready("email").await, 1);
    graph.host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn a15_a9_a_reaction_with_a_provider_waits_only_at_the_end() {
    let mut graph = Logged::new(9).await;
    let history = graph.provider(orders(["h1", "h2"])).await;
    graph.source("orders", 100).await;
    graph
        .is_built_to::<ScriptedReaction>("email", "orders", history)
        .await;
    let held = graph.disk.hold_write();
    let mut pushes = vec![graph.push_beside("orders", "o1")];
    held.entered().await.expect("the push");
    graph.host.start("email").await;
    // It has all of its data, and no place.
    assert_eq!(graph.host.received("email"), ["h1", "h2"]);
    assert_eq!(graph.doing("email"), Doing::Loads);
    assert!(graph.now().waiting.contains(&id("email")));
    assert_eq!(graph.host.times_ready("email").await, 0);
    pushes.push(graph.push_beside("orders", "o2"));
    quiet().await;
    assert_eq!(graph.pushed(), 1, "its sender is held");
    held.release();
    for push in pushes {
        answer(push).await.expect("a push");
    }
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["h1", "h2", "o2"]);
    assert_eq!(graph.host.script("history").count(Hook::Provide), 1);
    assert_eq!(graph.host.times_ready("email").await, 1);
    graph.host.no_event().await;
}

/// `email` reads `orders`, which is built last, and `returns`, whose push the store does not
/// have yet.
#[tokio::test(start_paused = true)]
async fn g10_a15_a_loaded_reaction_waits_for_the_object_first_and_then_for_the_store() {
    let mut graph = Logged::new(9).await;
    let history = graph.provider(orders(["h1"])).await;
    graph.source("returns", 100).await;
    graph.host.add::<ScriptedSource>("orders", 100);
    let inputs = json!({"inputs": ["o", "r"]});
    let loads = |plan: &mut ComponentPlan| plan.start = history;
    graph
        .host
        .add_with::<ScriptedReaction>("email", 1, inputs, loads);
    graph.host.connect_to("email", "o", "orders");
    graph.host.connect_to("email", "r", "returns");
    graph.begins("email").await;
    let waits_for = |graph: &Logged| graph.host.flow_of("email").senders_without_an_object;
    let held = graph.disk.hold_write();
    let mut pushes = vec![graph.push_beside("returns", "r1")];
    held.entered().await.expect("the push");
    pushes.push(graph.push_beside("returns", "r2"));
    quiet().await;
    // The object is the cause, and nobody is held.
    assert_eq!(graph.sent_by("returns"), 2);
    assert_eq!(graph.doing("email"), Doing::Loads);
    assert_eq!(waits_for(&graph), [id("orders")]);
    assert_eq!(graph.now().waiting, []);

    // With the object the store is the cause, and holds the senders.
    graph.host.build("orders", false);
    assert_eq!(graph.doing("email"), Doing::Loads);
    assert_eq!(waits_for(&graph), []);
    pushes.push(graph.push_beside("returns", "r3"));
    quiet().await;
    assert_eq!(graph.sent_by("returns"), 2);
    assert!(graph.now().waiting.contains(&id("email")));
    assert_eq!(graph.host.times_ready("email").await, 0);
    held.release();
    for push in pushes {
        answer(push).await.expect("a push");
    }
    graph.host.start("orders").await;
    graph.is_stored().await;
    // It was loaded once, and has what was pushed after its place.
    let mut received = graph.host.received("email");
    received.sort();
    assert_eq!(received, ["h1", "h1", "r3"]);
    assert_eq!(graph.host.script("history").count(Hook::Provide), 2);
    assert_eq!(graph.host.times_ready("email").await, 1);
    graph.host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn a15_a_continuous_model_that_loads_does_not_wait_for_the_store() {
    let mut graph = Logged::new(9).await;
    let history = graph.provider(orders(["h1"])).await;
    graph.host.script("orders").present_state(orders(["o0"]));
    graph.source("orders", 100).await;
    graph
        .is_built_to::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    graph
        .is_built_to::<ScriptedModel>("small-orders", "orders", history)
        .await;
    let held = graph.disk.hold_write();
    let push = graph.push_beside("orders", "o1");
    held.entered().await.expect("the push");
    for name in ["big-orders", "small-orders"] {
        graph.host.start(name).await;
        assert_eq!(graph.doing(name), Doing::Processes, "{name}");
        assert_eq!(graph.host.times_ready(name).await, 1);
    }
    held.release();
    answer(push).await.expect("a push");
    graph.is_stored().await;
    graph.host.no_event().await;
}

/// More pushes than the line has room for, each again as soon as it has its answer.
#[tokio::test(start_paused = true)]
async fn a15_s3_a_reaction_that_loads_begins_while_its_sender_is_busy() {
    for steps_behind in [0, 1, 3] {
        for from_provider in [false, true] {
            let mut graph = Logged::new(steps_behind).await;
            let mut start = Start::FromInputs;
            if from_provider {
                start = graph.provider(orders(["h1"])).await;
            }
            graph.host.script("orders").present_state(orders(["o0"]));
            graph.source("orders", 1000).await;
            graph
                .is_built_to::<ScriptedReaction>("email", "orders", start)
                .await;
            let ends = Arc::new(AtomicBool::new(false));
            let pushers: Vec<_> = (0..steps_behind + 2)
                .map(|_| {
                    let (script, ends) = (graph.host.script("orders"), ends.clone());
                    tokio::spawn(async move {
                        while !ends.load(SeqCst) {
                            script.push("out", orders(["o"])).await.expect("a push");
                            tokio::task::yield_now().await;
                        }
                    })
                })
                .collect();
            while graph.pushed() == 0 {
                tokio::task::yield_now().await;
            }
            let email = graph.host.object("email");
            email.hooks().start().await.expect("`start`");
            let object = graph.host.take_object("email");
            let runner = graph.host.runner.clone();
            #[allow(clippy::result_large_err)]
            let runs = runner.with_room(object, |runner, object| {
                runner.runs(object, StartedBy::Person)
            });
            runs.await
                .map_err(|refused| refused.error)
                .expect("it runs");
            // It loads, and gets what is pushed after its place.
            let script = graph.host.script("email");
            script.wait_records(10).await.expect("ten records");
            assert!(!ends.swap(true, SeqCst));
            for pusher in pushers {
                pusher.await.expect("pushed");
            }
            graph.is_stored().await;
            assert_eq!(graph.host.times_ready("email").await, 1);
            assert!(script.records()[0].is_starting_data());
            graph.host.no_event().await;
        }
    }
}

/// S3: who loads has its place, and a full buffer drops what it did not read.
#[tokio::test(start_paused = true)]
async fn b5_s3_a_sender_never_waits_for_a_reader_that_loads() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.host.script("orders").present_state(orders(["o0"]));
        graph.source("orders", 2).await;
        graph
            .is_built_to::<Stock>("big-orders", "orders", Start::FromInputs)
            .await;
        end().set();
        graph.host.start("big-orders").await;
        end().entered().await;
        for order in ["o1", "o2", "o3"] {
            graph.host.push(order).await.expect("a push");
        }
        let failure = graph.host.failure("big-orders").await;
        assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
        graph.host.fail("big-orders").await;
        graph.is_stored().await;
        has_nothing(&*graph.written.log, "big-orders").await;
        // The error ends with a start request, and the load begins again.
        graph.host.start("big-orders").await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        let loaded = Kept {
            records: 0,
            ..Kept::after(&["o0"])
        };
        assert_eq!(kept(&*graph.written.log, "big-orders").await, loaded);
        graph.host.no_event().await;
    }
}

/// S3: `email` reads `returns` and `big-orders`, which begins to load behind the last write. That
/// is no write, so the store has nothing to answer, and `returns` does not wait for the load.
#[tokio::test(start_paused = true)]
async fn a15_s3_a_sender_does_not_wait_for_the_load_of_another_sender() {
    let mut graph = Logged::new(9).await;
    graph.source("returns", 100).await;
    graph.host.script("orders").present_state(orders(["o0"]));
    graph.source("orders", 100).await;
    let new_orders = graph.host.script("new orders");
    new_orders.present_state(orders(["n0"]));
    let gate = new_orders.hold_step();
    graph
        .loads::<ScriptedModel>("new orders", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the step of the load");
    graph
        .loads::<Stock>("big-orders", "new orders", Start::FromInputs)
        .await;
    assert_eq!(graph.doing("big-orders"), Doing::Starts);
    let inputs = json!({"inputs": ["b", "r"]});
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    graph
        .host
        .add_with::<ScriptedReaction>("email", 1, inputs, empty);
    graph.host.connect_to("email", "b", "big-orders");
    graph.host.connect_to("email", "r", "returns");
    graph.host.build("email", false);
    quiet().await;

    let held = graph.disk.hold_write();
    let first = graph.push_beside("returns", "r1");
    held.entered().await.expect("the push");
    graph.host.start("email").await;
    end().set();
    gate.release();
    end().entered().await;
    held.release();
    answer(first).await.expect("a push");
    quiet().await;
    // The store has every write, and has not heard of the load.
    assert_eq!(graph.now().not_stored, 0);
    assert_eq!(graph.doing("big-orders"), Doing::Loads);
    assert_eq!(graph.doing("email"), Doing::Starts);
    answer(graph.push_beside("returns", "r2"))
        .await
        .expect("a push");
    quiet().await;
    // That write has said it.
    assert_ne!(graph.doing("email"), Doing::Starts);
    answer(graph.push_beside("returns", "r3"))
        .await
        .expect("a push");
    end().release();
    graph.is_stored().await;
    assert!(graph.host.received("email").contains(&"r3".to_owned()));
    assert_eq!(graph.host.times_ready("email").await, 1);
    graph.host.no_event().await;
}

// ---- The complete restart

/// `orders` with a buffer of two, `big-orders`, which has lost its place, and `email`.
pub async fn lost(steps_behind: usize) -> Logged {
    let mut graph = Logged::new(steps_behind).await;
    graph.host.script("orders").present_state(orders(["o0"]));
    graph.source("orders", 2).await;
    graph
        .loads::<Stock>("big-orders", "orders", Start::FromInputs)
        .await;
    graph.is_stored().await;
    graph
        .loads::<ScriptedReaction>("email", "big-orders", Start::Empty)
        .await;
    graph.is_stored().await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph.host.stop("big-orders").await;
    for order in ["o2", "o3", "o4"] {
        graph.host.push(order).await.expect("a push");
    }
    graph.is_stored().await;
    // The first start says the error (G9).
    graph.host.start("big-orders").await;
    let failure = graph.host.failure("big-orders").await;
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
    graph.host.fail("big-orders").await;
    graph.is_stored().await;
    graph
}

#[tokio::test(start_paused = true)]
async fn b6_a14_a_complete_restart_goes_through_the_line() {
    for steps_behind in [0, 1, 3] {
        let mut graph = lost(steps_behind).await;
        let before = graph.disk.writes();
        graph.host.start("big-orders").await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        let writes = graph.since(before);
        let at = |is: &dyn Fn(&GraphWrite) -> bool| {
            let at = writes.iter().enumerate().filter(|(_, write)| is(write));
            at.map(|(at, _)| at).collect::<Vec<_>>()
        };
        let erased = at(&|write| erases(write, "big-orders"));
        let loaded = at(&|write| write.session == Some(id("big-orders")));
        let of_email = at(&|write| erases(write, "email"));
        assert_eq!((erased.len(), loaded.len(), of_email.len()), (1, 1, 1));
        assert!(erased[0] < loaded[0]);
        assert_ne!(of_email[0], erased[0]);
        let log = graph.opens_again().await;
        let has = kept(&*log, "big-orders").await;
        let again = Kept {
            records: 0,
            ..Kept::after(&["o0"])
        };
        assert_eq!(has, again);
    }
}

/// G9, S7: the start of a component in error is more than one write, and the last ends the error.
/// Who was told that the component runs does not read that error meanwhile, because no event says
/// when it has ended.
#[tokio::test(start_paused = true)]
async fn g9_s7_a_component_that_was_started_again_is_failed_no_more() {
    for steps_behind in [0, 1] {
        let mut graph = lost(steps_behind).await;
        assert_eq!(graph.doing("big-orders"), Doing::Failed);
        let held = graph.disk.hold_write();
        graph.host.start_now("big-orders").await;
        held.entered().await.expect("the first write");
        assert_eq!(graph.doing("big-orders"), Doing::Starts);
        held.release();
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
    }
}

/// B7, L4: the process ends at each write of the two restarts. Each component has what it had
/// before, or nothing, or its new load.
#[tokio::test(start_paused = true)]
async fn b7_l4_a_crash_between_the_restarts_of_two_components_leaves_each_whole() {
    for steps_behind in [0, 1, 3] {
        let mut seen = Vec::new();
        for at in 1.. {
            let mut graph = lost(steps_behind).await;
            graph.disk.crash_at_write(at);
            graph.host.start("big-orders").await;
            if !graph.disk.crashed() {
                break;
            }
            let log = graph.opens_again().await;
            let mut has = kept(&*log, "big-orders").await;
            has.records = 0;
            let of = |orders: &[&str]| Kept {
                records: 0,
                ..Kept::after(orders)
            };
            let state = [of(&["o0", "o1"]), Kept::default(), of(&["o0"])];
            let state = state.iter().position(|state| *state == has);
            seen.push(state.unwrap_or_else(|| panic!("a half: {has:?}")));
        }
        assert!(seen.is_sorted(), "{seen:?}");
        assert!(seen.contains(&0) && seen.contains(&1), "{seen:?}");
    }
}

// ---- LG3: a sender that is there again

pub fn swap(host: &Host) -> (Input, Input) {
    let gone = host.input("big-orders", "orders");
    let back = host.input("big-orders", "new orders");
    (gone, back)
}

/// `orders` has left, and `big-orders` is at rest. `new orders` is there.
pub async fn sender_is_replaced(steps_behind: usize, loses: bool) -> Logged {
    let mut graph = Logged::new(steps_behind).await;
    graph.host.script("orders").present_state(orders(["o0"]));
    graph.source("orders", 1).await;
    graph.source("returns", 100).await;
    graph.reads::<ScriptedReaction>("audit", "returns").await;
    graph
        .loads::<Stock>("big-orders", "orders", Start::FromInputs)
        .await;
    graph.is_stored().await;
    graph
        .loads::<ScriptedReaction>("email", "big-orders", Start::Empty)
        .await;
    graph.is_stored().await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph.host.stop("big-orders").await;
    graph.is_stored().await;
    if loses {
        for order in ["o2", "o3"] {
            graph.host.push(order).await.expect("a push");
        }
    }
    graph.host.stop("orders").await;
    graph.is_stored().await;
    graph.host.leaves("orders").await;
    graph.is_stored().await;
    graph
        .host
        .script("new orders")
        .present_state(orders(["n0"]));
    graph.source("new orders", 1).await;
    graph
}

#[tokio::test(start_paused = true)]
async fn lg3_b6_a_reader_begins_again_when_its_sender_is_added_again() {
    for steps_behind in [0, 1, 3] {
        let mut graph = sender_is_replaced(steps_behind, false).await;
        let before = graph.disk.writes();
        let held = graph.disk.hold_write();
        let (gone, back) = swap(&graph.host);
        let done = graph.host.runner.sender_is_back(&gone, &back);
        done.expect("it is back");
        let push = graph.push_beside("returns", "between");
        held.entered().await.expect("the erasure");
        quiet().await;
        held.release();
        answer(push).await.expect("a push");
        graph.is_stored().await;
        let writes = graph.since(before);
        let pushed = writes.iter().position(|write| {
            let bytes = format!("{:?}", write.changes);
            let text = format!("{:?}", b"between");
            bytes.contains(text.trim_matches(['[', ']']))
        });
        let pushed = pushed.expect("the push");
        let erasures = writes.iter().enumerate();
        let erasures = erasures.filter(|(_, write)| erases(write, "big-orders"));
        let erasures: Vec<_> = erasures.map(|(at, _)| at).collect();
        assert_eq!(erasures.len(), 2, "it leaves, and it begins again");
        assert!(
            erasures.iter().all(|at| *at < pushed),
            "{erasures:?} {pushed}"
        );
        has_nothing(&*graph.written.log, "big-orders").await;
        graph.host.runner.remove(&id("orders")).expect("no reader");

        // The same object starts from the new sender.
        graph.host.start_as("big-orders", StartedBy::Graph).await;
        graph.is_stored().await;
        graph.host.push_at("new orders", "n1", 1).await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        assert_eq!(graph.host.received("email"), ["o1", "n1"]);
        let log = graph.opens_again().await;
        let has = kept(&*log, "big-orders").await;
        assert_eq!((has.count, has.indexed), (Some(2), 2));
        assert_eq!(has.notices, ["n0", "n1"]);
        graph.host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn lg3_a_refused_return_of_a_sender_changes_nothing() {
    for steps_behind in [0, 1, 3] {
        let graph = sender_is_replaced(steps_behind, false).await;
        let names = ["big-orders", "email", "returns", "new orders"];
        let (before, seen) = (graph.disk.writes(), graph.seen(&names));
        let (gone, back) = swap(&graph.host);
        let cycle = Input {
            sender: id("big-orders"),
            ..back.clone()
        };
        let refused = graph.host.runner.sender_is_back(&gone, &cycle);
        assert!(matches!(refused, Err(RunnerError::Cycle(_))), "{refused:?}");
        quiet().await;
        assert_eq!(graph.disk.writes(), before);
        assert_eq!(graph.seen(&names), seen);
        assert_eq!(graph.now().not_stored, 0);
        // It can still come back.
        let done = graph.host.runner.sender_is_back(&gone, &back);
        done.expect("it is back");
    }
}

/// G9, LG6: the store has the error too, until the start request that ends it.
#[tokio::test(start_paused = true)]
async fn g9_a_reader_in_error_stays_in_error_when_its_sender_is_added_again() {
    for steps_behind in [0, 1, 3] {
        let mut graph = sender_is_replaced(steps_behind, true).await;
        let (gone, back) = swap(&graph.host);
        let done = graph.host.runner.sender_is_back(&gone, &back);
        done.expect("it is back");
        graph.is_stored().await;
        let log = graph.written.log.clone();
        assert!(has_error(&*log, "big-orders").await);

        graph.host.start("big-orders").await;
        match graph.host.failure("big-orders").await {
            Failure::LostItsPlace(inputs) => assert_eq!(inputs[0].sender, "new orders"),
            other => panic!("another failure: {other}"),
        }
        graph.host.fail("big-orders").await;
        graph.is_stored().await;
        assert!(has_error(&*log, "big-orders").await, "it is not over");
        let refused = graph.host.try_start("big-orders", StartedBy::Graph).await;
        assert!(matches!(refused, Err(RunnerError::InError { .. })));

        let before = graph.disk.writes();
        graph.host.start("big-orders").await;
        graph.is_stored().await;
        assert!(!has_error(&*log, "big-orders").await);
        let writes = graph.since(before);
        let error = key_of(IN_ERROR, "in", "");
        let rows = rows_of("big-orders");
        let ends = writes
            .iter()
            .position(|write| deletes(write, &rows, &error));
        let began = writes.iter().position(|write| write.session.is_some());
        assert!(ends.is_some() && ends < began, "{ends:?} {began:?}");
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        assert_eq!(graph.host.times_ready("big-orders").await, 2);
        graph.host.no_event().await;
    }
}

/// G9, LG6: the next sender leaves too, before the reader has begun. It holds nothing but its error,
/// so its connection is taken away, and another sender comes at its IN port. The store has the error
/// until the start of a person.
#[tokio::test(start_paused = true)]
async fn g9_lg6_the_error_of_a_reader_outlives_its_connection() {
    for steps_behind in [0, 1, 3] {
        let mut graph = sender_is_replaced(steps_behind, true).await;
        let (gone, back) = swap(&graph.host);
        let done = graph.host.runner.sender_is_back(&gone, &back);
        done.expect("it is back");
        graph.is_stored().await;
        let has = graph.host.runner.has_something_of(&back.reader);
        assert!(has.expect("a component"), "{steps_behind}: its error");
        graph.host.stop("new orders").await;
        graph.is_stored().await;
        graph.host.leaves("new orders").await;
        graph.is_stored().await;
        let done = graph.host.runner.disconnect(&back);
        done.expect("it holds nothing but its error");
        graph.is_stored().await;
        graph.host.runner.remove(&back.sender).expect("it is free");
        graph.is_stored().await;
        graph.source("last orders", 1).await;
        graph.host.connect("big-orders", "last orders");
        graph.is_stored().await;
        let log = graph.written.log.clone();
        assert!(has_error(&*log, "big-orders").await, "{steps_behind}");

        graph.host.start("big-orders").await;
        match graph.host.failure("big-orders").await {
            Failure::LostItsPlace(inputs) => assert_eq!(inputs[0].sender, "last orders"),
            other => panic!("another failure: {other}"),
        }
        graph.host.fail("big-orders").await;
        graph.is_stored().await;
        let refused = graph.host.try_start("big-orders", StartedBy::Graph).await;
        assert!(matches!(refused, Err(RunnerError::InError { .. })));
        assert!(has_error(&*log, "big-orders").await, "{steps_behind}");
        graph.host.start("big-orders").await;
        graph.is_stored().await;
        assert!(!has_error(&*log, "big-orders").await, "{steps_behind}");
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        graph.host.no_event().await;
    }
}

/// G9: with its switch off the start request is no write, and the error goes with the next one.
#[tokio::test(start_paused = true)]
async fn g9_an_error_that_ends_without_a_write_goes_with_the_next_one() {
    let mut graph = sender_is_replaced(3, true).await;
    let (gone, back) = swap(&graph.host);
    let done = graph.host.runner.sender_is_back(&gone, &back);
    done.expect("it is back");
    graph.is_stored().await;
    graph.host.start("big-orders").await;
    graph.host.failure("big-orders").await;
    graph.host.fail("big-orders").await;
    graph.is_stored().await;
    graph.host.command("big-orders", Command::Stop);
    graph.is_stored().await;
    graph.host.start("big-orders").await;
    graph.is_stored().await;
    graph.host.command("big-orders", Command::Start);
    graph.is_stored().await;
    assert!(!has_error(&*graph.written.log, "big-orders").await);
    assert_eq!(graph.doing("big-orders"), Doing::Processes);
    graph.host.no_event().await;
}

/// G6: an object that begins again has no error, in the graph and in the store.
#[tokio::test(start_paused = true)]
async fn g6_g9_a_new_object_ends_the_error_that_the_store_has() {
    // With nine places all of the writes of the call are on the line at once.
    for steps_behind in [0, 1, 3, 9] {
        let mut graph = sender_is_replaced(steps_behind, true).await;
        let (gone, back) = swap(&graph.host);
        let done = graph.host.runner.sender_is_back(&gone, &back);
        done.expect("it is back");
        graph.is_stored().await;
        assert!(has_error(&*graph.written.log, "big-orders").await);
        graph.host.build("big-orders", false);
        graph.is_stored().await;
        assert!(!has_error(&*graph.written.log, "big-orders").await);
        graph.host.start_as("big-orders", StartedBy::Graph).await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Processes);
        graph.host.no_event().await;
    }
}

// ---- LG3: another plan

fn stock_plan(start: Start) -> ComponentPlan {
    Host::plan::<Stock>("big-orders", 7, &json!({}), |plan| plan.start = start)
}

#[tokio::test(start_paused = true)]
async fn lg3_a_component_whose_object_has_gone_gets_a_new_plan() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.host.script("orders").present_state(orders(["o0"]));
        graph.source("orders", 100).await;
        graph.source("returns", 100).await;
        graph
            .is_built_to::<Stock>("big-orders", "orders", Start::Empty)
            .await;
        graph.host.object_gone("big-orders").expect("it is gone");
        graph.is_stored().await;
        let before = graph.disk.writes();
        let held = graph.disk.hold_write();
        let planned = graph.host.runner.replan(stock_plan(Start::FromInputs));
        planned.expect("a new plan");
        let push = graph.push_beside("returns", "between");
        held.entered().await.expect("the erasure");
        held.release();
        answer(push).await.expect("a push");
        graph.is_stored().await;
        let writes = graph.since(before);
        assert!(erases(&writes[0], "big-orders"));

        // It has its connection, its new size and its new way to start.
        graph.begins("big-orders").await;
        graph.host.push("o1").await.expect("a push");
        graph.is_stored().await;
        let ports = graph.host.runner.ports_of(&id("big-orders"));
        assert_eq!(ports.expect("the ports").outputs[0].size, 7);
        let has = kept(&*graph.written.log, "big-orders").await;
        assert_eq!(has.notices, ["o0", "o1"]);

        graph.host.stop("big-orders").await;
        graph.is_stored().await;
        graph.host.object_gone("big-orders").expect("it is gone");
        graph.is_stored().await;
        let refused = graph.host.runner.replan(stock_plan(Start::Empty));
        let is_it = matches!(&refused, Err(RunnerError::HasRun(name)) if name == "big-orders");
        assert!(is_it, "{refused:?}");
        graph.host.no_event().await;
    }
}

// ---- A store that fails

#[tokio::test(start_paused = true)]
async fn l1_a_store_that_fails_during_a_load_ends_the_graph() {
    for steps_behind in [0, 1, 3] {
        // At a step of the load: the write is the one of a push beside it.
        let mut graph = Logged::new(steps_behind).await;
        graph.stock_loads(orders(["o1"])).await;
        graph.disk.fail_write(1);
        graph.host.push("o2").await.expect_err("the store failed");
        has_ended(&mut graph, &["orders", "big-orders"]).await;
        has_nothing(&*graph.opens_again().await, "big-orders").await;

        // At the end of the load.
        let mut graph = Logged::new(steps_behind).await;
        graph.stock_loads(orders(["o1"])).await;
        graph.disk.fail_write(1);
        end().release();
        has_ended(&mut graph, &["orders", "big-orders"]).await;
        has_nothing(&*graph.opens_again().await, "big-orders").await;
    }
}

/// The load has all of its data and waits for the object of `returns`, with its open session.
#[tokio::test(start_paused = true)]
async fn l1_g10_a_store_that_fails_while_a_load_waits_for_its_place_ends_the_graph() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        let history = graph.provider(orders(["h1"])).await;
        graph.source("orders", 100).await;
        graph.host.add::<ScriptedSource>("returns", 100);
        graph.loads::<Stock>("big-orders", "returns", history).await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Loads);
        graph.disk.fail_write(1);
        graph.host.push("o1").await.expect_err("the store failed");
        has_ended(&mut graph, &["orders", "big-orders", "history"]).await;
        has_nothing(&*graph.opens_again().await, "big-orders").await;
    }
}

/// C6: the session can have a half of the change, so nothing of the load goes into a write.
#[tokio::test(start_paused = true)]
async fn b2_a_change_of_the_index_that_fails_in_a_load_fails_the_step() {
    let mut graph = Logged::new(3).await;
    let changes = orders(["ignores a change that failed", "o1"]);
    graph.host.script("orders").present_state(changes);
    graph.source("orders", 100).await;
    graph
        .is_built_to::<Stock>("big-orders", "orders", Start::FromInputs)
        .await;
    // The two counts of the step are the changes before it.
    graph.disk.fail_index_change(3);
    graph.host.start("big-orders").await;
    let failure = graph.host.failure("big-orders").await;
    assert!(matches!(failure, Failure::Step { .. }), "{failure}");
    graph.host.fail("big-orders").await;
    graph.is_stored().await;
    has_nothing(&*graph.written.log, "big-orders").await;
    graph.host.start("big-orders").await;
    graph.is_stored().await;
    assert_eq!(graph.doing("big-orders"), Doing::Processes);
    graph.host.no_event().await;
}

/// The watcher hears of each load, each step of it and its end once.
#[tokio::test(start_paused = true)]
async fn b2_the_end_of_a_load_that_waits_for_the_store_is_told_once() {
    for steps_behind in [0, 1, 3] {
        let told = Arc::new(Seen::default());
        let options = Options {
            watcher: Some(told.clone()),
            ..Options::default()
        };
        let mut graph = Logged::with(steps_behind, options).await;
        graph.stock_loads(orders(["o1", "o2"])).await;
        let held = graph.disk.hold_write();
        let push = graph.push_beside("orders", "o3");
        held.entered().await.expect("the push");
        end().release();
        quiet().await;
        held.release();
        answer(push).await.expect("a push");
        graph.is_stored().await;
        let heard = told.of("big-orders");
        let loads = heard.iter().filter(|it| it.starts_with("load"));
        let loads: Vec<_> = loads.collect();
        assert_eq!(loads, ["load", "loaded 2 of in", "load Done"]);
        assert_eq!(graph.host.times_ready("big-orders").await, 1);
    }
}

/// The runner is closed in the middle of a load, and while a load waits for its place.
#[tokio::test(start_paused = true)]
async fn b2_a_runner_that_closes_ends_a_load() {
    for steps_behind in [0, 1, 3] {
        let mut graph = Logged::new(steps_behind).await;
        graph.stock_loads(orders(["o1"])).await;
        graph.host.runner.close().await;
        has_nothing(&*graph.opens_again().await, "big-orders").await;

        let mut graph = Logged::new(steps_behind).await;
        let history = graph.provider(orders(["h1"])).await;
        graph.host.add::<ScriptedSource>("orders", 100);
        graph.loads::<Stock>("big-orders", "orders", history).await;
        graph.is_stored().await;
        assert_eq!(graph.doing("big-orders"), Doing::Loads);
        graph.host.runner.close().await;
        has_nothing(&*graph.opens_again().await, "big-orders").await;
    }
}
