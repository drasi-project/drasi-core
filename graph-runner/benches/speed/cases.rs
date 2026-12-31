// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The cases, each on a runtime with one thread and on one with four.

use std::{
    collections::BTreeMap,
    sync::atomic::Ordering::SeqCst,
    time::{Duration, Instant},
};

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_contracts::contract::{Change, IndexHandle, Node, StopMode};
use drasi_core::in_memory_index::in_memory_session::in_memory_index_set;
use drasi_graph_runner::{IndexStore, Start};
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts};
use serde_json::{json, Value};
use tokio::sync::mpsc::channel;

use crate::{
    count,
    graph::{buffer, id, Graph},
    line,
    parts::{order, Email, Orders, Pass},
    rounds, runtimes, Options,
};

/// The same changes through a plain channel between two tasks.
pub fn floor(options: &Options) {
    let records = options.records(1_000_000);
    for (threads, runtime) in runtimes() {
        let name = format!("floor: a channel, {threads}");
        if !options.wants(&name) {
            continue;
        }
        let once = || {
            runtime.block_on(async {
                let begin = Instant::now();
                let (sender, mut receiver) = channel::<Vec<Change>>(1000);
                tokio::spawn(async move {
                    for n in 0..records {
                        let _ = sender.send(vec![order(n)]).await;
                    }
                });
                let reads = tokio::spawn(async move {
                    let mut read = 0;
                    while let Some(changes) = receiver.recv().await {
                        read += changes.len();
                    }
                    read as u64
                });
                assert_eq!(reads.await.expect("the reader"), records);
                begin.elapsed()
            })
        };
        once();
        let mut times: Vec<_> = (0..options.runs).map(|_| once()).collect();
        count::begin();
        once();
        line(&name, records, &mut times, 0.0, Some(count::end()));
    }
}

fn names(name: &str, count: usize) -> Vec<String> {
    (0..count).map(|n| format!("{name}{n}")).collect()
}

/// One hop, a chain, readers of one source, and sources of one reader.
pub fn flow(options: &Options) {
    let wants = |name: String| options.wants(&name).then_some(name);
    for (threads, runtime) in runtimes() {
        if let Some(name) = wants(format!("hop, {threads}")) {
            runtime.block_on(async {
                let mut graph = Graph::new();
                graph.source("orders", json!({})).await;
                let orders = ["orders".to_owned()];
                graph.reaction("email", &orders, Duration::ZERO).await;
                let records = options.records(1_000_000);
                let round = (1, records, records);
                rounds(options, &name, &mut graph, round, 1.0).await;
            });
        }
        if let Some(name) = wants(format!("chain of three hops, {threads}")) {
            runtime.block_on(async {
                let mut graph = Graph::new();
                line_of_four(&graph, false).await;
                let records = options.records(300_000);
                let round = (1, records, records);
                rounds(options, &name, &mut graph, round, 3.0).await;
                looks_for_copies(&graph).await;
            });
        }
        for readers in [1_usize, 10, 100] {
            let Some(name) = wants(format!("one source, {readers} readers, {threads}")) else {
                continue;
            };
            runtime.block_on(async {
                let mut graph = Graph::new();
                graph.source("orders", json!({})).await;
                for reader in names("email", readers) {
                    let orders = ["orders".to_owned()];
                    graph.reaction(&reader, &orders, Duration::ZERO).await;
                }
                let records = options.records(1_000_000 / readers as u64);
                let round = (1, records, records);
                rounds(options, &name, &mut graph, round, readers as f64).await;
                looks_for_copies(&graph).await;
            });
        }
        for (sources, window) in [(2_usize, 0), (10, 0), (2, 10), (10, 10)] {
            let name = format!("join of {sources}, window {window} ms, {threads}");
            let Some(name) = wants(name) else {
                continue;
            };
            runtime.block_on(async {
                let mut graph = Graph::new();
                let senders = names("orders", sources);
                for sender in &senders {
                    graph.source(sender, json!({})).await;
                }
                let window = Duration::from_millis(window);
                graph.reaction("email", &senders, window).await;
                let all = if window.is_zero() { 500_000 } else { 50_000 };
                let each = options.records(all / sources as u64);
                let all = each * sources as u64;
                if window.is_zero() {
                    let round = (sources as u64, each, all);
                    rounds(options, &name, &mut graph, round, 1.0).await;
                } else {
                    joins_with_a_window(options, &name, sources, all).await;
                }
            });
        }
        if let Some(name) = wants(format!("hop, scripted components, {threads}")) {
            runtime.block_on(scripted(options, &name, 0));
        }
        if let Some(name) = wants(format!("chain, scripted components, {threads}")) {
            runtime.block_on(scripted(options, &name, 2));
        }
    }
}

/// The reader does `all` records, and each source has as many, so none of them is done
/// before the reader is. Behind a source that is done, and still runs, the reader waits
/// its window for each record of the others (C5), and the case would measure that.
///
/// A new graph for each run: the sources of a run still have records.
async fn joins_with_a_window(options: &Options, name: &str, sources: usize, all: u64) {
    let mut times = Vec::new();
    let mut counted = None;
    for run in 0..=options.runs + 1 {
        let mut graph = Graph::new();
        let senders = names("orders", sources);
        for sender in &senders {
            graph.source(sender, json!({})).await;
        }
        let window = Duration::from_millis(10);
        graph.reaction("email", &senders, window).await;
        if run > options.runs {
            count::begin();
        }
        let begin = Instant::now();
        graph.case.go(all, all);
        graph.case.finished().await;
        let took = begin.elapsed();
        match run {
            0 => {}
            run if run > options.runs => counted = Some(count::end()),
            _ => times.push(took),
        }
        graph.is_well();
        graph.runner.close().await;
    }
    line(name, all, &mut times, 1.0, counted);
}

/// `orders`, `big_orders`, `rush_orders` and `email`.
async fn line_of_four(graph: &Graph, writes: bool) {
    graph.source("orders", json!({})).await;
    graph.model("big_orders", "orders", writes).await;
    graph.model("rush_orders", "big_orders", writes).await;
    let rush = ["rush_orders".to_owned()];
    graph.reaction("email", &rush, Duration::ZERO).await;
}

/// C2: every reader gets the contents that the source made.
async fn looks_for_copies(graph: &Graph) {
    let case = &graph.case;
    case.looks_for_copies.store(true, SeqCst);
    for _ in 0..100 {
        case.go(1, 1);
        case.finished().await;
    }
    case.looks_for_copies.store(false, SeqCst);
    let copies = case.copies.load(SeqCst);
    assert_eq!(copies, 0, "the contents of a change were copied");
}

/// The components of the tests, which note every call. Each run has a new graph.
async fn scripted(options: &Options, name: &str, models: usize) {
    let records = options.records(20_000);
    let mut times = Vec::new();
    for run in 0..=options.runs {
        let scripts = Scripts::new();
        let mut graph = Graph::new();
        graph.instance = scripts.instance().clone();
        let settings = json!({});
        let size = buffer(records as usize + 1);
        let sizes = |plan: &mut drasi_graph_runner::ComponentPlan| {
            plan.buffers.insert("out".to_owned(), size);
        };
        graph.add::<ScriptedSource>("orders", &settings, sizes);
        graph.starts::<ScriptedSource>("orders", &settings).await;
        let mut sender = "orders".to_owned();
        for model in names("big_orders", models) {
            graph.add::<ScriptedModel>(&model, &settings, sizes);
            graph.connect(&model, "in", &sender);
            graph.starts::<ScriptedModel>(&model, &settings).await;
            sender = model;
        }
        graph.add::<ScriptedReaction>("email", &settings, |_| {});
        graph.connect("email", "in", &sender);
        graph.starts::<ScriptedReaction>("email", &settings).await;
        let out = scripts.script("orders").outputs().await.expect("`run`");
        let begin = Instant::now();
        for n in 0..records {
            out.push("out", order(n)).await.expect("a push");
        }
        let email = scripts.script("email");
        for steps in (0..records as usize)
            .step_by(1000)
            .chain([records as usize])
        {
            let waited = email.wait_count(Hook::Step, steps).await;
            waited.expect("the steps");
        }
        if run > 0 {
            times.push(begin.elapsed());
        }
        graph.is_well();
        graph.runner.close().await;
    }
    line(name, records, &mut times, 0.0, None);
}

/// Sources that send nothing, each with a reader.
async fn at_rest(graph: &Graph, components: usize) {
    for n in 0..components / 2 {
        let (sender, reader) = (format!("orders_{n}"), format!("audit_{n}"));
        graph.source(&sender, json!({"idle": true})).await;
        let settings = json!({"inputs": [sender], "apart": true});
        graph
            .reaction_with(&reader, settings, &[sender], |_| {})
            .await;
    }
}

/// One chain is busy, and every other component is Running and has nothing to do.
pub fn rest(options: &Options) {
    for (threads, runtime) in runtimes() {
        for others in [0_usize, 1_000, 10_000] {
            let name = format!("a chain beside {others} at rest, {threads}");
            if !options.wants(&name) {
                continue;
            }
            runtime.block_on(async {
                let mut graph = Graph::new();
                let begin = Instant::now();
                at_rest(&graph, others).await;
                line_of_four(&graph, false).await;
                let built = begin.elapsed();
                let records = options.records(200_000);
                let round = (1, records, records);
                rounds(options, &name, &mut graph, round, 3.0).await;
                println!("{:<44} built and started in {built:.2?}", "");
            });
        }
    }
}

/// A model that writes one key of its state in each step.
pub fn state(options: &Options) {
    for (threads, runtime) in runtimes() {
        for keys in [10_u64, 100_000] {
            let name = format!("a step that writes one of {keys} keys, {threads}");
            if !options.wants(&name) {
                continue;
            }
            runtime.block_on(async {
                let mut graph = Graph::new();
                graph.case.orders.store(keys, SeqCst);
                graph.source("orders", json!({})).await;
                graph.model("big_orders", "orders", true).await;
                let big = ["big_orders".to_owned()];
                graph.reaction("email", &big, Duration::ZERO).await;
                // At least once each key, before anything is measured.
                graph.case.go(keys, keys);
                graph.case.finished().await;
                let records = options.records(300_000);
                let round = (1, records, records);
                rounds(options, &name, &mut graph, round, 2.0).await;
            });
        }
    }
}

// ---- The real query

fn big_orders() -> Value {
    json!({
        "query": "MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total",
        "result": { "label": "BigOrder" },
    })
}

fn rush_orders() -> Value {
    json!({
        "query": "MATCH (b:BigOrder) WHERE b.total > 1000 RETURN b.id AS id",
        "result": { "label": "RushOrder" },
    })
}

/// The changes of 2,000 orders, and how many records `big-orders` and `rush-orders`
/// send for them.
fn changes(records: u64) -> (Vec<Change>, u64, u64) {
    let mut random = 7_u64;
    let mut below = |end: u64| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (random >> 33) % end
    };
    let above = |least: u64, total: Option<u64>| total.filter(|total| *total > least);
    let mut totals: BTreeMap<u64, u64> = BTreeMap::new();
    let (mut big, mut rush) = (0, 0);
    let changes = (0..records).map(|_| {
        let (id, total) = (below(2_000), below(2_000));
        let node = || {
            let id = id.to_string();
            Node::new("Order", &id).set("id", id.as_str())
        };
        let gone = totals.contains_key(&id) && below(4) == 0;
        let (before, after, change) = if gone {
            (totals.remove(&id), None, Change::delete(id.to_string()))
        } else {
            let node = node().set("total", total as i64);
            match totals.insert(id, total) {
                None => (None, Some(total), Change::insert(node)),
                before => (before, Some(total), Change::update(node)),
            }
        };
        big += u64::from(above(100, before) != above(100, after));
        let (was, is) = (above(1000, before), above(1000, after));
        rush += u64::from(was.is_some() != is.is_some());
        change
    });
    (changes.collect(), big, rush)
}

fn index() -> IndexStore {
    let set = in_memory_index_set(false);
    IndexStore {
        handle: IndexHandle {
            elements: set.element_index,
            archive: None,
            results: set.result_index,
            delayed: set.future_queue,
        },
        session: set.session_control,
    }
}

/// `orders`, two real queries and `email`, as in `tests/query/volume.rs`.
pub fn query(options: &Options) {
    for ((threads, runtime), others) in runtimes().iter().flat_map(|one| [(one, 0), (one, 1_000)]) {
        let records = options.records(if others == 0 { 100_000 } else { 10_000 });
        let name = format!("two real queries beside {others} at rest, {threads}");
        if !options.wants(&name) {
            continue;
        }
        let (all, big, rush) = changes(records);
        let mut times = Vec::new();
        let mut counted = None;
        runtime.block_on(async {
            for run in 0..=options.runs + 1 {
                let mut graph = Graph::new();
                let sizes = |plan: &mut drasi_graph_runner::ComponentPlan| {
                    plan.buffers
                        .insert("out".to_owned(), buffer(records as usize));
                };
                at_rest(&graph, others).await;
                let scripts = Scripts::new();
                graph.instance = scripts.instance().clone();
                let none = json!({});
                graph.add::<ScriptedSource>("orders", &none, sizes);
                graph.starts::<ScriptedSource>("orders", &none).await;
                for (name, sender, settings) in [
                    ("big_orders", "orders", big_orders()),
                    ("rush_orders", "big_orders", rush_orders()),
                ] {
                    graph.add::<ContinuousQuery>(name, &settings, |plan| {
                        sizes(plan);
                        plan.index = Some(index());
                    });
                    graph.connect(name, sender, sender);
                    graph.starts::<ContinuousQuery>(name, &settings).await;
                }
                let sender = ["rush_orders".to_owned()];
                graph.reaction("email", &sender, Duration::ZERO).await;
                let out = scripts.script("orders").outputs().await.expect("`run`");
                let mine = all.clone();
                if run > options.runs {
                    count::begin();
                }
                let begin = Instant::now();
                graph.case.go(0, rush);
                let pushes = tokio::spawn(async move {
                    // As for the other cases, the reader is not left far behind.
                    let port = out.port("out").expect("the port");
                    for (n, change) in mine.into_iter().enumerate() {
                        while n % 64 == 0 && port.readers()[0].behind > 500 {
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                        out.push("out", change).await.expect("a push");
                    }
                });
                graph.case.finished().await;
                let took = begin.elapsed();
                match run {
                    0 => {}
                    run if run > options.runs => counted = Some(count::end()),
                    _ => times.push(took),
                }
                pushes.await.expect("the pushes");
                graph.is_well();
                graph.runner.close().await;
            }
        });
        let steps = (records + big + rush) as f64 / records as f64;
        line(&name, records, &mut times, steps, counted);
        println!("{:<44} {steps:.2} steps for each change", "");
    }
}

/// A reader that starts from a sender with 100,000 rows. The sender goes on, and so does
/// a second source with a reader of its own, which says how long a push took at most.
pub fn starting_data(options: &Options) {
    for (threads, runtime) in runtimes() {
        for covers in [0_u64, 50_000] {
            let name = format!("a start with 100000 rows, {covers} covered, {threads}");
            if !options.wants(&name) {
                continue;
            }
            runtime.block_on(async {
                let mut loads = Vec::new();
                let (mut pushes, mut turns, mut before) = (Vec::new(), Vec::new(), Vec::new());
                let mut passed_over = 0;
                for run in 0..=options.runs {
                    let mut graph = Graph::new();
                    let settings = json!({"positions": covers > 0, "free": true});
                    // Everything that is sent during the load waits in the buffer.
                    graph.add::<Orders>("orders", &settings, |plan| {
                        plan.buffers.insert("out".to_owned(), buffer(10_000_000));
                    });
                    graph.starts::<Orders>("orders", &settings).await;
                    graph.source("orders_2", json!({"measures": true})).await;
                    let sender = ["orders_2".to_owned()];
                    let apart = json!({"inputs": sender, "apart": true});
                    graph.reaction_with("audit", apart, &sender, |_| {}).await;
                    let case = graph.case.clone();
                    case.rows.store(100_000, SeqCst);
                    case.covers.store(covers, SeqCst);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    case.longest_turn.store(0, SeqCst);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let at_rest = case.longest_turn.load(SeqCst);

                    let sender = ["orders".to_owned()];
                    let settings = json!({"inputs": sender});
                    graph.add::<Email>("email", &settings, |plan| {
                        plan.start = Start::FromInputs;
                    });
                    graph.connect("email", "orders", "orders");
                    case.go(5_000_000, u64::MAX);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    case.longest_push.store(0, SeqCst);
                    case.longest_turn.store(0, SeqCst);
                    let sent = case.sent.load(SeqCst);
                    let begin = Instant::now();
                    graph.starts::<Email>("email", &settings).await;
                    // It follows when it does the records that are sent now.
                    while graph.runner.flow_of(&id("email")).expect("a flow").doing
                        != drasi_graph_runner::Doing::Processes
                    {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    case.first_record().await;
                    let took = begin.elapsed();
                    if run > 0 {
                        loads.push(took);
                        pushes.push(case.longest_push.load(SeqCst));
                        turns.push(case.longest_turn.load(SeqCst));
                        passed_over = case.first.load(SeqCst) - sent;
                        before.push(at_rest);
                    }
                    graph.is_well();
                    let stops = graph.runner.stops(&id("orders"), StopMode::Abort);
                    stops.expect("a stop");
                    graph.runner.close().await;
                }
                line(&name, 100_000, &mut loads, 0.0, None);
                for (what, mut nanos) in [
                    ("the longest push of another source", pushes),
                    ("its longest turn, with 1 ms of sleep", turns),
                    ("the same before the load", before),
                ] {
                    nanos.sort_unstable();
                    let ms = |nanos: u64| nanos as f64 / 1e6;
                    let (middle, worst) = (nanos[nanos.len() / 2], nanos[nanos.len() - 1]);
                    let (middle, worst) = (ms(middle), ms(worst));
                    println!("{:<44} {what}: {middle:.2} ms, worst {worst:.2} ms", "");
                }
                println!("{:<44} records before the first one: {passed_over}", "");
            });
        }
    }
}

/// `add` and `connect` as the graph grows. The time of a call is the mean of the last
/// hundred.
pub fn build(options: &Options) {
    for (shape, most) in [
        ("chain", 1_000),
        ("chain", 10_000),
        ("star", 1_000),
        ("star", 10_000),
    ] {
        let name = format!("build a {shape} of {most}");
        if !options.wants(&name) {
            continue;
        }
        let (_, runtime) = runtimes().into_iter().next().expect("a runtime");
        runtime.block_on(async {
            let graph = Graph::new();
            let source = json!({});
            let begin = Instant::now();
            graph.add::<Orders>("orders", &source, |_| {});
            let (mut adds, mut connects) = (Duration::ZERO, Duration::ZERO);
            let mut points = Vec::new();
            let mut sender = "orders".to_owned();
            for n in 1..=most {
                let model = format!("model{n}");
                let settings = json!({"inputs": [sender]});
                let start = Instant::now();
                graph.add::<Pass>(&model, &settings, |_| {});
                let added = Instant::now();
                graph.connect(&model, &sender, &sender);
                adds += added - start;
                connects += added.elapsed();
                if shape == "chain" {
                    sender = model;
                }
                if n % 100 == 0 {
                    if [100, 1_000, 5_000, 10_000].contains(&n) {
                        points.push((n, adds / 100, connects / 100));
                    }
                    (adds, connects) = (Duration::ZERO, Duration::ZERO);
                }
            }
            println!("{name:<44} {:.2?} in all", begin.elapsed());
            for (n, add, connect) in points {
                println!("{:<44} at {n:>6}: add {add:.2?}, connect {connect:.2?}", "");
            }
        });
    }
}
