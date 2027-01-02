// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! G6, UF2 in a logged graph: an object is exchanged together with its plan and its inputs, and
//! a component without an object gets another plan. What the component was before is erased in
//! the log first (LG3), and a crash anywhere leaves a graph that goes on (L4).

use std::{num::NonZeroUsize, time::Duration};

use drasi_contracts::contract::{prelude::*, ComponentObject};
use drasi_graph_runner::{
    Command, ComponentPlan, Input, Observed, Options, Prepared, RunnerError, Start, StartedBy,
};
use drasi_scripted_components::{
    ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use ordered_float::OrderedFloat;
use serde_json::{json, Value};

use crate::{
    begins_from_store::{of_the_flow, READING},
    exchange::{actions, input, no_change, pauses, were_observed, without_out},
    host::{id, orders, quiet, Before, Host},
    loads_logged::has_nothing,
    logged::{waits, Logged},
    observed::replays,
    one_write::{kept, stock_alone, Kept, Stock},
};

const NAMES: [&str; 4] = ["orders", "returns", "big-orders", "email"];

/// `orders`, which feeds `big-orders`, which feeds `email`, and `returns` beside them. All run,
/// and `email` has got one order.
async fn line(steps_behind: usize) -> Logged {
    let mut graph = Logged::line(steps_behind).await;
    let returns = graph.host.script("returns");
    returns.present_state(orders(["r0"]));
    graph.source("returns", 100).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph
}

fn size(records: usize) -> NonZeroUsize {
    NonZeroUsize::new(records).expect("a size")
}

/// The plan reads `returns`, and has a new OUT port before the one that `email` reads.
fn other_ports() -> (Value, [Input; 1]) {
    let settings = json!({"inputs": ["back"], "outputs": ["early", "out"]});
    (settings, [input("big-orders", "back", "returns", "out")])
}

/// It has another size too, another window and another way to start.
fn prepares(graph: &Logged) -> (Prepared, ComponentObject) {
    let (settings, inputs) = other_ports();
    let host = &graph.host;
    let other = |plan: &mut ComponentPlan| {
        plan.start = Start::FromInputs;
        plan.reorder_window = Duration::from_millis(5);
        plan.buffers.insert("out".to_owned(), size(7));
    };
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, other);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    (prepared, object.expect("an object"))
}

impl Logged {
    /// The component pauses, and the store has that.
    async fn is_paused(&mut self, name: &str) {
        pauses(&mut self.host, name).await;
        self.is_stored().await;
    }

    async fn is_stopped(&mut self, name: &str) {
        self.host.stop(name).await;
        self.is_stored().await;
    }

    async fn is_started(&mut self, name: &str) {
        self.host.start_as(name, StartedBy::Graph).await;
        self.is_stored().await;
    }

    async fn sends(&self, sender: &str, order: &'static str) {
        let push = self.push_beside(sender, order).await;
        push.expect("no panic").expect("a push");
        self.is_stored().await;
    }

    fn has_something_of(&self, name: &str) -> bool {
        let has = self.host.runner.has_something_of(&id(name));
        has.expect("a component")
    }
}

#[tokio::test(start_paused = true)]
async fn uf2_a_logged_graph_exchanges_an_object_with_its_plan() {
    for steps_behind in [0, 1, 3] {
        let mut graph = line(steps_behind).await;
        // The check puts nothing on the line, and does not wait for room there.
        let held = graph.disk.hold_write();
        let pushes = graph.pushes_beside(["o2", "o3", "o4"]);
        quiet().await;
        let on_the_line = graph.now().not_stored;
        assert_eq!(on_the_line, steps_behind.max(1));
        let so_far = actions(&graph.host);
        let (prepared, object) = prepares(&graph);
        assert_eq!(graph.now().not_stored, on_the_line);
        assert_eq!(actions(&graph.host), so_far);
        held.release();
        pushes.await.expect("pushed");
        graph.is_stored().await;

        graph.is_paused("big-orders").await;
        let before = graph.host.exchanges("big-orders", &prepared, object);
        let before = before.expect("exchanged");
        assert_eq!(before.inputs, [input("big-orders", "in", "orders", "out")]);
        graph.is_stored().await;
        has_nothing(&*graph.written.log, "big-orders").await;
        graph.is_started("big-orders").await;
        graph.sends("orders", "o5").await;
        graph.sends("returns", "r1").await;

        let email = graph.host.script("email");
        let mut received = graph.host.received("email");
        // The pushes that waited for the store have no order.
        received[..4].sort();
        assert_eq!(received, ["o1", "o2", "o3", "o4", "r1"]);
        assert_eq!(email.objects().len(), 1, "it keeps its object");
        let records = email.records();
        let epochs: Vec<_> = records
            .iter()
            .map(|it| it.id().position().epoch())
            .collect();
        assert!(epochs[4] > epochs[3], "{epochs:?}");
        let ports = graph.host.runner.ports_of(&id("big-orders"));
        let ports = ports.expect("its ports").outputs;
        let ports: Vec<_> = ports
            .iter()
            .map(|it| (&*it.name, it.size, it.readers.len()))
            .collect();
        assert_eq!(ports, [("early", 100, 0), ("out", 7, 1)]);
        let of_the_new = graph.host.received("big-orders");
        assert!(of_the_new.ends_with(&["r0".to_owned(), "r1".to_owned()]));
        replays(&mut graph.host, &NAMES);
        graph.host.no_event().await;
    }
}

/// The next process has the definition from before the exchange or the one from after it. What a
/// crash leaves of `big-orders` is all that it was, or nothing.
#[tokio::test(start_paused = true)]
async fn l4_a_crash_at_each_write_of_an_exchange_leaves_a_graph_that_goes_on() {
    for steps_behind in [0, 1, 3] {
        for (keeps_it, is_new) in [(false, false), (false, true), (true, false), (true, true)] {
            let what = format!("{steps_behind} behind, {keeps_it}, {is_new}");
            let mut crashes = 0;
            for at in 1.. {
                let mut graph = stock_alone(steps_behind, Options::default()).await;
                graph.source("returns", 100).await;
                graph.reads::<ScriptedReaction>("email", "big-orders").await;
                for order in ["o1", "o2"] {
                    graph.sends("orders", order).await;
                }
                let (none, inputs) = (json!({}), [input("big-orders", "in", "returns", "out")]);
                let prepared =
                    graph
                        .host
                        .prepares::<Stock>("big-orders", &none, &inputs, no_change);
                let prepared = prepared.expect("prepared");
                let object = graph.host.staged_for::<Stock>(&prepared, &none);
                graph.is_paused("big-orders").await;
                match keeps_it {
                    true => graph.disk.crash_after_write(at),
                    false => graph.disk.crash_at_write(at),
                }
                let object = object.expect("an object");
                let exchanged = graph.host.exchanges("big-orders", &prepared, object);
                exchanged.expect("exchanged");
                quiet().await;
                if !graph.disk.crashed() {
                    break;
                }
                crashes += 1;
                if is_new {
                    let big_orders = id("big-orders");
                    graph.host.inputs.retain(|input| input.reader != big_orders);
                    graph.host.inputs.extend(inputs);
                }
                graph.crashes(steps_behind).await;
                let is_erased = keeps_it || at > 1 || is_new;
                let has = match is_erased {
                    true => Kept::default(),
                    false => Kept {
                        records: 0,
                        ..Kept::after(&["o1", "o2"])
                    },
                };
                let log = &graph.written.log;
                assert_eq!(kept(&**log, "big-orders").await, has, "{what}, {at}");
                graph.all_go_on(&NAMES).await;
                let sender = ["orders", "returns"][usize::from(is_new)];
                graph.sends(sender, "last").await;
                let count = Some(if is_erased { 1.0 } else { 3.0 });
                let last = Some(("last".to_owned(), count, count));
                assert_eq!(graph.counts().last().cloned(), last, "{what}, {at}");
                replays(&mut graph.host, &NAMES);
            }
            // The erase of `big-orders` and of the sender of its notices, the beginning of both, and
            // `email`, which restarts completely: it gives all up, and begins.
            assert_eq!(crashes, 6, "{what}");
        }
    }
}

/// The store does not answer, and the call has returned.
#[tokio::test(start_paused = true)]
async fn l2_nothing_comes_between_the_erase_and_the_new_beginning() {
    for steps_behind in [0, 1] {
        let mut graph = line(steps_behind).await;
        let (prepared, object) = prepares(&graph);
        graph.is_paused("big-orders").await;
        were_observed(&mut graph.host);
        let held = graph.disk.hold_stored();
        let exchanged = graph.host.exchanges("big-orders", &prepared, object);
        exchanged.expect("exchanged");
        held.entered().await.expect("the erase");
        let push = graph.push_beside("orders", "o2");
        let runner = graph.host.runner.clone();
        let email = id("email");
        let command = runner.with_room((), |runner, ()| runner.command(&email, Command::Stop));
        let mut command = Box::pin(command);
        assert!(waits(&mut command).await);
        quiet().await;
        let refused = [
            runner.stops(&id("email"), StopMode::Abort),
            runner.prepares(prepared.plan().clone(), vec![]).map(|_| ()),
        ];
        for refused in refused {
            let waits = matches!(refused, Err(RunnerError::WaitsForTheStore));
            assert!(waits, "{refused:?}");
        }
        // What does not wait finds the component as it is after the call.
        assert!(!graph.has_something_of("big-orders"));
        let side = prepared.graph_side();
        assert!(side.check_port("early").is_ok());
        let renamed = runner.renamed(&id("big-orders"), "large-orders");
        renamed.expect("another name");
        assert!(!push.is_finished());
        held.release();
        push.await.expect("no panic").expect("a push");
        command.await.expect("a command");
        graph.is_stored().await;
        assert!(!graph.host.flow_of("email").switched_on);
        graph.host.command("email", Command::Start);
        graph.is_stored().await;

        let readers = runner.readers(&id("returns"), "out").expect("a port");
        assert_eq!(&*readers[0].name, "large-orders");
        let actions = were_observed(&mut graph.host);
        let changed = |it: &Observed| matches!(it, Observed::ChangedInPlace { .. });
        let at = actions.iter().position(changed).expect("the exchange");
        let Observed::ChangedInPlace { component, .. } = actions[at] else {
            unreachable!()
        };
        // What the store has is no action of the graph.
        let acts = |it: &&Observed| !matches!(it, Observed::Stored(_));
        let mut before = actions[..at].iter().filter(acts);
        let only_its_own = before
            .all(|it| matches!(it, Observed::Changed { component: of, .. } if *of == component));
        assert!(only_its_own, "{actions:?}");
        let next = actions[at + 1..].iter().find(acts).expect("the new object");
        let begins = matches!(next, Observed::Changed { component: of, report, .. }
            if *of == component && report.object.is_some());
        assert!(begins, "{next:?}");
        graph.is_started("big-orders").await;
        graph.sends("returns", "r1").await;
        assert_eq!(graph.host.received("email"), ["o1", "r1"]);
    }
}

/// B3: `big-orders` names its provider while its exchange waits for the store.
#[tokio::test(start_paused = true)]
async fn l2_b3_a_provider_that_is_named_while_an_exchange_waits_counts() {
    let mut graph = line(0).await;
    graph.host.script("history").provide(orders(["h1"]));
    graph.host.add::<ScriptedBootstrapProvider>("history", 1);
    graph.begins("history").await;
    let (settings, inputs) = other_ports();
    let from_a_provider = |plan: &mut ComponentPlan| plan.start = Start::FromMissingProvider;
    let host = &graph.host;
    let prepared =
        host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, from_a_provider);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    graph.is_paused("big-orders").await;
    let held = graph.disk.hold_stored();
    let object = object.expect("an object");
    let exchanged = graph.host.exchanges("big-orders", &prepared, object);
    exchanged.expect("exchanged");
    let runner = graph.host.runner.clone();
    let named = runner.names_provider(&id("big-orders"), Some(id("history")));
    named.expect("it is named");
    held.release();
    graph.is_stored().await;
    graph.is_started("big-orders").await;
    graph.sends("returns", "r1").await;
    assert_eq!(graph.host.received("big-orders"), ["o1", "h1", "r1"]);
}

/// P7, LG3: `email` reads the port that goes. It keeps its object, when it has one, and no data.
#[tokio::test(start_paused = true)]
async fn p7_a_reader_at_rest_of_a_port_that_goes_is_erased_too() {
    for (steps_behind, has_an_object) in [(0, true), (0, false), (1, true), (3, false)] {
        let mut graph = line(steps_behind).await;
        let (prepared, object) = without_out(&mut graph.host).await;
        graph.is_stored().await;
        // One that runs refuses it, and nothing has changed.
        let (seen, so_far) = (graph.seen(&NAMES), actions(&graph.host));
        let refused = graph.host.runner.built_with(&prepared, object, None).err();
        let refused = refused.expect("a refusal");
        let has_run = matches!(refused.error, RunnerError::ReaderHasRun(_));
        assert!(has_run, "{refused:?}");
        assert_eq!((graph.seen(&NAMES), actions(&graph.host)), (seen, so_far));

        graph.is_stopped("email").await;
        if !has_an_object {
            graph.host.object_gone("email").expect("its object is gone");
            graph.is_stored().await;
        }
        assert!(graph.has_something_of("email"));
        let exchanged = graph
            .host
            .exchanges("big-orders", &prepared, refused.object);
        exchanged.expect("exchanged");
        assert!(
            !graph.has_something_of("email"),
            "also before the store has it"
        );
        graph.is_stored().await;
        assert!(!graph.has_something_of("email"));
        let log = graph.written.log.clone();
        assert_eq!(of_the_flow(&*log, READING, "email").await, 0);
        graph.is_started("big-orders").await;
        graph.sends("orders", "o2").await;

        // The port is there again, and `email` begins with what comes then.
        let inputs = [input("big-orders", "in", "orders", "out")];
        let none = json!({});
        let prepared =
            graph
                .host
                .prepares::<ScriptedModel>("big-orders", &none, &inputs, no_change);
        let prepared = prepared.expect("prepared");
        let object = graph.host.staged_for::<ScriptedModel>(&prepared, &none);
        graph.is_paused("big-orders").await;
        let object = object.expect("an object");
        let exchanged = graph.host.exchanges("big-orders", &prepared, object);
        exchanged.expect("exchanged");
        graph.is_stored().await;
        graph.host.connect("email", "big-orders");
        if !has_an_object {
            graph.host.build("email", true);
            graph.is_stored().await;
        }
        for name in ["big-orders", "email"] {
            graph.is_started(name).await;
        }
        graph.sends("orders", "o3").await;
        assert_eq!(graph.host.received("email"), ["o1", "o3"]);
        replays(&mut graph.host, &NAMES);
        graph.host.no_event().await;
    }
}

/// The index of the component is one and the same for both objects.
#[tokio::test(start_paused = true)]
async fn u40_an_object_that_is_built_beside_reaches_no_index_before_the_exchange() {
    for steps_behind in [0, 3] {
        let mut graph = stock_alone(steps_behind, Options::default()).await;
        graph.reads::<ScriptedReaction>("email", "big-orders").await;
        graph.sends("orders", "o1").await;
        let (none, inputs) = (json!({}), [input("big-orders", "in", "orders", "out")]);
        let prepared = graph
            .host
            .prepares::<Stock>("big-orders", &none, &inputs, no_change);
        let prepared = prepared.expect("prepared");
        let object = graph.host.staged_for::<Stock>(&prepared, &none);
        let index = prepared.graph_side().index().expect("an index");
        let one = OrderedFloat(1.0);
        let refused = index.results.increment_value_count(0, one, 1).await;
        let refused = refused.expect_err("a refusal").to_string();
        assert!(
            refused.contains("the object is not in use yet"),
            "{refused}"
        );
        // The old one works with its index.
        graph.sends("orders", "o2").await;
        graph.is_paused("big-orders").await;

        let held = graph.disk.hold_stored();
        let object = object.expect("an object");
        let before = graph.host.exchanges("big-orders", &prepared, object);
        let before: Before = before.expect("exchanged");
        held.entered().await.expect("the erase");
        // It answers at once, and has nothing of the old object.
        let count = index.results.get_value_count(0, one).await;
        assert_eq!(count.expect("a read"), 0);
        held.release();
        graph.is_stored().await;
        graph.is_started("big-orders").await;
        graph.sends("orders", "o3").await;

        // The old object is put back. What it writes to its index is a part of its step.
        let prepared = graph.host.runner.prepares(before.plan, before.inputs);
        let prepared = prepared.expect("prepared");
        graph.is_paused("big-orders").await;
        let object = before.object.into_object();
        let exchanged = graph.host.exchanges("big-orders", &prepared, object);
        exchanged.expect("exchanged");
        graph.is_stored().await;
        graph.is_started("big-orders").await;
        for order in ["o4", "o5"] {
            graph.sends("orders", order).await;
        }
        let counts = [
            ("o1", 1.0),
            ("o2", 2.0),
            ("o3", 1.0),
            ("o4", 1.0),
            ("o5", 2.0),
        ];
        let counts = counts.map(|(order, n)| (order.to_owned(), Some(n), Some(n)));
        assert_eq!(graph.counts(), counts);
        // C6: the graph sees a change of it that failed, whatever the object answers.
        graph.disk.fail_index_change(2);
        graph.push_beside("orders", "ignores a change that failed");
        let failure = graph.host.failure("big-orders").await.to_string();
        assert!(
            failure.contains("a change of the index failed"),
            "{failure}"
        );
        let has = kept(&*graph.opens_again().await, "big-orders").await;
        let nothing_waits = Kept {
            records: 0,
            ..Kept::after(&["o4", "o5"])
        };
        assert_eq!(has, nothing_waits);
    }
}

/// `big-orders` had no index, and the log has none of it.
#[tokio::test(start_paused = true)]
async fn u40_a_plan_that_needs_an_index_for_the_first_time_gets_it_with_the_exchange() {
    let mut graph = line(1).await;
    let (none, inputs) = (json!({}), [input("big-orders", "in", "orders", "out")]);
    let prepared = graph
        .host
        .prepares::<Stock>("big-orders", &none, &inputs, no_change);
    let prepared = prepared.expect("prepared");
    let object = graph.host.staged_for::<Stock>(&prepared, &none);
    let index = prepared.graph_side().index().expect("an index");
    let one = OrderedFloat(1.0);
    assert!(index.results.get_value_count(0, one).await.is_err());
    graph.is_paused("big-orders").await;
    let object = object.expect("an object");
    let exchanged = graph.host.exchanges("big-orders", &prepared, object);
    exchanged.expect("exchanged");
    let count = index.results.get_value_count(0, one).await;
    assert_eq!(count.expect("a read"), 0);
    graph.is_stored().await;
    graph.is_started("big-orders").await;
    graph.sends("orders", "o2").await;
    let counted = ("o2".to_owned(), Some(1.0), Some(1.0));
    assert_eq!(graph.counts().last(), Some(&counted));
}

/// LG3: what the log has of it goes, and its next object is built as the one of a new component.
/// It can have left the graph before.
#[tokio::test(start_paused = true)]
async fn lg3_a_component_without_an_object_gets_another_place() {
    for (steps_behind, has_left) in [(0, false), (0, true), (1, false), (3, true)] {
        let mut graph = line(steps_behind).await;
        let (prepared, object) = prepares(&graph);
        let runner = graph.host.runner.clone();
        let refused = runner.gets_its_place(&prepared);
        let has_one = matches!(refused, Err(RunnerError::HasAnObject(_)));
        assert!(has_one, "{refused:?}");
        graph.is_stopped("big-orders").await;
        match has_left {
            true => graph.host.leaves("big-orders").await,
            false => graph.host.object_gone("big-orders").expect("it is gone"),
        }
        graph.is_stored().await;
        let (seen, so_far) = (graph.seen(&NAMES), actions(&graph.host));
        let refused = runner.built_with(&prepared, object, None).err();
        let refused = refused.expect("a refusal").error;
        let has_none = matches!(refused, RunnerError::NotBuilt(_));
        assert!(has_none, "{refused:?}");
        assert_eq!((graph.seen(&NAMES), actions(&graph.host)), (seen, so_far));

        assert_eq!(graph.has_something_of("big-orders"), !has_left);
        runner.gets_its_place(&prepared).expect("its place");
        assert!(!graph.has_something_of("big-orders"));
        // Asked before the store has answered.
        let (settings, inputs) = other_ports();
        graph.host.settings("big-orders", settings);
        let object = graph.host.staged("big-orders");
        graph.is_stored().await;
        has_nothing(&*graph.written.log, "big-orders").await;
        let ports = runner.ports_of(&id("big-orders")).expect("its ports");
        assert_eq!(ports.inputs[0].input, inputs[0]);

        graph.host.switches_to("big-orders", object, true);
        graph.is_stored().await;
        graph.is_started("big-orders").await;
        graph.sends("orders", "o2").await;
        graph.sends("returns", "r1").await;
        assert_eq!(graph.host.received("email"), ["o1", "r1"]);
        assert_eq!(graph.host.script("email").objects().len(), 1);
        replays(&mut graph.host, &NAMES);
        graph.host.no_event().await;
    }
}

/// L3: the source gets another OUT port while the store does not have its last push. The push has its
/// answer all the same, and the new one is told only of what it has sent itself.
#[tokio::test(start_paused = true)]
async fn l3_lg3_a_push_that_waits_for_the_store_is_not_one_of_the_new_source() {
    for (name, has_an_object) in [
        ("orders", true),
        ("orders", false),
        ("returns", true),
        ("returns", false),
    ] {
        let mut graph = line(3).await;
        let settings = json!({"outputs": ["early", "out"]});
        let host = &graph.host;
        let prepared = host.prepares::<ScriptedSource>(name, &settings, &[], no_change);
        let prepared = prepared.expect("prepared");
        let object = host.staged_for::<ScriptedSource>(&prepared, &settings);
        let step = host.script("big-orders").hold_step();
        let held = graph.disk.hold_stored();
        let push = graph.push_beside(name, "o2");
        held.entered().await.expect("asked");
        if has_an_object {
            pauses(&mut graph.host, name).await;
            let exchanged = graph
                .host
                .exchanges(name, &prepared, object.expect("an object"));
            exchanged.expect("exchanged");
        } else {
            graph.host.stop(name).await;
            graph.host.object_gone(name).expect("it is gone");
            let got = graph.host.runner.gets_its_place(&prepared);
            got.expect("its place");
        }
        let on_the_line = graph.now().not_stored;
        assert!(!push.is_finished() && on_the_line == 3, "{on_the_line}");
        were_observed(&mut graph.host);
        held.release();
        push.await.expect("no panic").expect("the log has it");
        graph.is_stored().await;
        step.release();
        if !has_an_object {
            graph.host.settings(name, settings);
            graph.host.build(name, true);
            graph.is_stored().await;
        }
        graph.is_started(name).await;
        let accepted = |it: &Observed| matches!(it, Observed::Accepted(_));
        let so_far = were_observed(&mut graph.host);
        assert!(!so_far.iter().any(accepted), "{so_far:?}");
        graph.sends(name, "o3").await;
        let so_far = were_observed(&mut graph.host);
        assert_eq!(so_far.into_iter().filter(accepted).count(), 1, "{name}");
        graph.host.no_event().await;
    }
}

/// The data is of an earlier process. S8: this one brings another size for a buffer of the log when
/// the component goes on, and here it gets another plan before that.
#[tokio::test(start_paused = true)]
async fn s8_a_component_that_gets_another_place_has_the_sizes_of_that_plan() {
    let mut graph = line(1).await;
    let plan = graph.host.plan_of("big-orders");
    plan.buffers.insert("out".to_owned(), size(7));
    graph.crashes(1).await;
    assert!(graph.has_something_of("big-orders"), "the log has it");
    let (settings, inputs) = other_ports();
    let host = &mut graph.host;
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, no_change);
    let got = host.runner.gets_its_place(&prepared.expect("prepared"));
    got.expect("its place");
    host.settings("big-orders", settings);
    graph.is_stored().await;
    assert!(!graph.has_something_of("big-orders"));
    has_nothing(&*graph.written.log, "big-orders").await;
    graph.all_go_on(&NAMES).await;
    let ports = graph.host.runner.ports_of(&id("big-orders"));
    let ports = ports.expect("its ports").outputs;
    assert_eq!([ports[0].size, ports[1].size], [100, 100]);
}

/// Nobody has anything of `audit`.
#[tokio::test(start_paused = true)]
async fn lg3_a_component_that_was_never_built_gets_another_place() {
    for steps_behind in [0, 1, 3] {
        let mut graph = line(steps_behind).await;
        graph.host.add::<ScriptedReaction>("audit", 1);
        graph.is_stored().await;
        graph.host.connect("audit", "orders");
        let inputs = [input("audit", "in", "returns", "out")];
        let prepared =
            graph
                .host
                .prepares::<ScriptedReaction>("audit", &json!({}), &inputs, no_change);
        let got = graph
            .host
            .runner
            .gets_its_place(&prepared.expect("prepared"));
        got.expect("its place");
        graph.is_stored().await;
        graph.begins("audit").await;
        graph.sends("orders", "o2").await;
        graph.sends("returns", "r1").await;
        assert_eq!(graph.host.received("audit"), ["r1"]);
        replays(&mut graph.host, &["orders", "returns", "audit"]);
    }
}

/// In a memory graph such a component is removed and added.
#[tokio::test(start_paused = true)]
async fn m1_a_component_of_a_memory_graph_gets_no_place_without_an_object() {
    let mut host = Host::line().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    let prepared = host.prepares::<ScriptedModel>("big-orders", &json!({}), &inputs, no_change);
    let prepared = prepared.expect("prepared");
    host.stop("big-orders").await;
    host.object_gone("big-orders").expect("it is gone");
    let so_far = actions(&host);
    let refused = host.runner.gets_its_place(&prepared);
    let is_in_memory = matches!(refused, Err(RunnerError::InAMemoryGraph(_)));
    assert!(is_in_memory, "{refused:?}");
    assert_eq!(actions(&host), so_far);
}

#[tokio::test(start_paused = true)]
async fn lg2_who_has_something_to_lose() {
    for steps_behind in [None, Some(0), Some(3)] {
        let (mut host, graph) = match steps_behind {
            None => (Host::line().await, None),
            Some(steps_behind) => {
                let graph = Logged::line(steps_behind).await;
                (graph.host, Some((graph.disk, graph.written)))
            }
        };
        let is_logged = graph.is_some();
        let has = |host: &Host| {
            let has = host.runner.has_something_of(&id("audit"));
            has.expect("a component")
        };
        host.add::<ScriptedReaction>("audit", 100);
        quiet().await;
        host.connect("audit", "big-orders");
        assert!(!has(&host), "it has no object");
        host.build("audit", false);
        quiet().await;
        assert!(!has(&host), "it was never started");
        host.start("audit").await;
        quiet().await;
        assert!(has(&host));
        host.stop("audit").await;
        quiet().await;
        assert!(has(&host));
        host.object_gone("audit").expect("it is gone");
        quiet().await;
        // LG2: the data of a logged graph does not go with the object.
        assert_eq!(has(&host), is_logged);
        host.build("audit", is_logged);
        quiet().await;
        assert_eq!(has(&host), is_logged);
        host.leaves("audit").await;
        assert!(
            !has(&host),
            "it was erased, also when the store has still to hear it"
        );
    }
}

/// A reader takes its place when its sender has an object (G10). It has been started before that, so
/// the runner takes no other connection of it, and says so here.
#[tokio::test(start_paused = true)]
async fn lg2_a_reader_that_waits_for_its_sender_has_something_to_lose() {
    for steps_behind in [None, Some(0), Some(3)] {
        let (mut host, _graph) = match steps_behind {
            None => (Host::line().await, None),
            Some(steps_behind) => {
                let graph = Logged::line(steps_behind).await;
                (graph.host, Some((graph.disk, graph.written)))
            }
        };
        let has = |host: &Host| {
            let has = host.runner.has_something_of(&id("audit"));
            has.expect("a component")
        };
        host.stop("big-orders").await;
        host.object_gone("big-orders").expect("it is gone");
        host.add::<ScriptedReaction>("audit", 100);
        quiet().await;
        host.connect("audit", "big-orders");
        host.build("audit", false);
        quiet().await;
        assert!(!has(&host), "it was never started");
        host.start("audit").await;
        quiet().await;
        assert!(has(&host), "{steps_behind:?}");
        host.stop("audit").await;
        quiet().await;
        assert!(has(&host), "{steps_behind:?}");
        host.leaves("audit").await;
        assert!(!has(&host), "{steps_behind:?}");
    }
}
