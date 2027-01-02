// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One script, run once for each write that it makes, and the process ends at that write or
//! after it (L1, L3, L4, LG4, LG5, A16). A next process goes on with the rest of the script.

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    status::{ComponentFilter, Flow},
};
use drasi_test_graph::prelude::*;
use tokio::select;

use crate::{a_moment, counts, order, sends, started};

/// The running example with these fields of `big-orders`, and with `audit` or without it.
fn definition(steps_behind: u32, big_orders: &str, audit: &str) -> String {
    format!(
        "
version: 1
graph: {{ kind: logged, stateStore: disk, stepsBehind: {steps_behind} }}
stateStores: {{ disk: {{ kind: test.state-store/scripted }} }}
sources: {{ orders: {{ kind: test.source/scripted }} }}
continuousModels:
  big-orders:
    {{ kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders], {big_orders} }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
{audit}"
    )
}

/// It loads from the present state of `big-orders`.
const AUDIT: &str = "  audit: { kind: test.reaction/scripted, inputs: [big-orders] }\n";
/// They need a new object, which keeps the data.
const NEW_SETTINGS: &str = "config: { keptSetting: 1 }";

/// A line of the script. The next process can do each again, except an order: nobody sends one
/// twice.
#[derive(Clone, Copy)]
enum Line {
    Starts,
    Order(&'static str),
    /// A definition with these fields of `big-orders` and with or without `audit`.
    Applies(&'static str, &'static str),
    Stops(&'static str),
    StartsAgain(&'static str),
    Switches(&'static str, Flow),
}

const SCRIPT: [Line; 11] = [
    Line::Starts,
    Line::Order("1"),
    Line::Order("2"),
    Line::Applies("", AUDIT),
    Line::Stops("big-orders"),
    Line::StartsAgain("big-orders"),
    Line::Applies(NEW_SETTINGS, AUDIT),
    Line::Order("3"),
    Line::Applies(NEW_SETTINGS, ""),
    Line::Switches("email", Flow::Off),
    Line::Switches("email", Flow::On),
];

async fn does(
    graph: &TestGraph,
    line: Line,
    steps_behind: u32,
    accepted: &mut usize,
) -> Result<()> {
    let core = graph.core();
    match line {
        Line::Starts => return graph.start().await,
        Line::Order(id) => {
            graph.send("orders", order(id)).await?;
            *accepted += 1;
        }
        Line::Applies(big_orders, audit) => {
            let text = definition(steps_behind, big_orders, audit);
            core.apply(GraphDefinition::from_yaml(&text)?).await?;
        }
        Line::Stops(name) => core.stop_component(name).await?,
        Line::StartsAgain(name) => {
            core.start_component(name).await?;
        }
        Line::Switches(name, flow) => core.set_flow(name, flow).await?,
    }
    graph.settled().await
}

/// What is there when the script is over.
#[derive(Debug, Clone, PartialEq)]
struct End {
    /// The counts that `email` got, each once.
    email: Vec<i64>,
    /// The last count that `audit` got before it was removed.
    audit: Option<i64>,
    components: BTreeMap<String, (LifecycleState, Flow)>,
    needs_fixing: usize,
}

struct Run {
    writes: u64,
    /// How many orders the source heard to be accepted.
    accepted: usize,
    /// How many orders `big-orders` got.
    processed: usize,
    end: End,
}

/// How the process ends at the write with this number.
type Crash = (u64, fn(&Script, u64));

/// Does each line of the script. At the crash the next process begins, and goes on with it.
async fn run(steps_behind: u32, crash: Option<Crash>) -> Result<Run> {
    let write = crash.map(|(n, _)| n);
    let text = definition(steps_behind, "", "");
    let graph = TestGraph::from_yaml(text).not_started().await?;
    graph.script("big-orders").keep(Keep::Count);
    let disk = graph.script("disk");
    let before = disk.writes();
    let held = crash.and_then(|(n, crash)| {
        crash(&disk, n);
        held_if_ahead(&disk, n, steps_behind)
    });
    let (mut accepted, mut next) = (0, 0);
    while let Some(line) = SCRIPT.get(next).copied() {
        let done = select! {
            biased;
            done = does(&graph, line, steps_behind, &mut accepted) => done,
            Ok(()) = disk.wait_crash() => Err(Error::permanent("the process has ended")),
            never = lets_go(held.as_ref()) => never,
        };
        match done {
            Ok(()) => next += 1,
            Err(_) if disk.crashed() => {
                let accepted = graph.core().configuration()?.desired;
                graph.restart().await?;
                let goes_on_with = graph.core().configuration()?.desired;
                assert_eq!(goes_on_with, accepted, "write {write:?}");
                next += usize::from(matches!(line, Line::Starts | Line::Order(_)));
            }
            Err(error) => return Err(error),
        }
    }
    each_record_once_in_order(&graph, steps_behind, write);
    let core = graph.core();
    let components = core.components(ComponentFilter::all()).await?;
    let components = components
        .into_iter()
        .map(|it| (it.name, (it.state, it.flow)));
    let processed = graph.sent("big-orders");
    let processed: BTreeSet<_> = processed.iter().map(Change::id).collect();
    Ok(Run {
        writes: disk.writes() - before,
        accepted,
        processed: processed.len(),
        end: End {
            email: counts(&graph, "email"),
            audit: counts(&graph, "audit").last().copied(),
            components: components.collect(),
            needs_fixing: core.needs_fixing().await?.len(),
        },
    })
}

/// At some steps behind, write `n` waits before the process ends at it, so that the graph goes
/// ahead of its store.
fn held_if_ahead(disk: &Script, n: u64, steps_behind: u32) -> Option<Gate> {
    if steps_behind == 0 {
        return None;
    }
    let gates: Vec<_> = (0..n).map(|_| disk.hold_write()).collect();
    let (last, others) = gates.split_last()?;
    others.iter().for_each(Gate::release);
    Some(last.clone())
}

/// Lets the write go a moment after it has come to the gate, and has no end.
async fn lets_go(gate: Option<&Gate>) -> Result<()> {
    if let Some(gate) = gate {
        gate.entered().await?;
        a_moment().await;
        gate.release();
    }
    std::future::pending().await
}

/// The records of `big-orders` that `email` got, and the orders that they come from, are each of
/// one epoch, and their numbers go on. A record comes a second time only when the process ended
/// before the store had the step with it.
#[track_caller]
fn each_record_once_in_order(graph: &TestGraph, steps_behind: u32, write: Option<u64>) {
    let records = graph.script("email").records();
    let mut seen = BTreeSet::new();
    let once = records.iter().map(Record::id);
    let once: Vec<_> = once.filter(|id| seen.insert(id.to_string())).collect();
    let most = match write {
        Some(_) => 1.max(steps_behind as usize),
        None => 0,
    };
    let seen = format!("write {write:?}: {records:?}");
    assert!(records.len() - once.len() <= most, "{seen}");
    let orders = once.iter().filter_map(|id| id.cause());
    let orders: Vec<_> = orders.map(|id| id.position()).collect();
    let counts: Vec<_> = once.iter().map(|id| id.position()).collect();
    assert_eq!(orders.len(), counts.len());
    for pair in orders.windows(2).chain(counts.windows(2)) {
        assert_eq!(pair[0].epoch(), pair[1].epoch(), "{seen}");
        assert_eq!(pair[0].number() + 1, pair[1].number(), "{seen}");
    }
}

/// Runs the script once for each of its writes. Returns how many of the runs took back an order
/// that `big-orders` had processed.
async fn a_crash_at_each_write(steps_behind: u32, crash: fn(&Script, u64)) -> Result<usize> {
    let without = run(steps_behind, None).await?;
    assert_eq!(without.accepted, 3);
    assert_eq!(without.end.email, [1, 2, 3]);
    assert_eq!(without.end.needs_fixing, 0);
    let mut took_back = 0;
    for n in 1.. {
        let run = run(steps_behind, Some((n, crash))).await;
        let run = run.map_err(|error| Error::permanent(format!("write {n}: {error}")))?;
        let counted = run.end.email.len();
        let may_be = run.accepted..=3;
        assert!(may_be.contains(&counted), "write {n}: {:?}", run.end);
        let email = without.end.email[..counted].to_vec();
        let end = End {
            audit: email.last().copied(),
            email,
            ..without.end.clone()
        };
        assert_eq!(run.end, end, "write {n}");
        took_back += usize::from(run.processed > counted);
        if run.writes < n {
            assert!(n > 20, "the script has {} writes", run.writes);
            break;
        }
    }
    Ok(took_back)
}

#[tokio::test]
async fn l1_l3_l4_a_crash_at_each_write_of_a_script() -> Result<()> {
    assert_eq!(a_crash_at_each_write(0, Script::crash_at_write).await?, 0);
    Ok(())
}

#[tokio::test]
async fn l1_l3_l4_a_crash_after_each_write_of_a_script() -> Result<()> {
    let took_back = a_crash_at_each_write(0, Script::crash_after_write).await?;
    assert_eq!(took_back, 0);
    Ok(())
}

/// The graph is ahead of its store when the process ends, and the crash takes that back.
#[tokio::test]
async fn l2_l4_a_crash_at_each_write_while_the_graph_is_ahead() -> Result<()> {
    assert!(a_crash_at_each_write(3, Script::crash_at_write).await? > 0);
    Ok(())
}

#[tokio::test]
async fn l2_l4_a_crash_after_each_write_while_the_graph_is_ahead() -> Result<()> {
    a_crash_at_each_write(3, Script::crash_after_write).await?;
    Ok(())
}

// ---------------------------------------------------------------------
// What that script does not meet.
// ---------------------------------------------------------------------

const CRASHES: [fn(&Script, u64); 2] = [Script::crash_at_write, Script::crash_after_write];

/// The source writes the number of its last order with each push (C6). So it finds in the next
/// process what the store has, also an order whose push had no answer, and sends only the rest.
#[tokio::test]
async fn a16_a_source_goes_on_after_the_last_order_that_was_stored() -> Result<()> {
    for crash in CRASHES {
        for n in 1.. {
            let graph = started(0).await?;
            let (orders, disk) = (graph.script("orders"), graph.script("disk"));
            let before = disk.writes();
            crash(&disk, n);
            loop {
                if disk.crashed() {
                    graph.restart().await?;
                }
                let out = orders.outputs().await?;
                let last: u64 = out.state().get("last").await?.unwrap_or(0);
                if last == 3 {
                    break;
                }
                let next = order(&(last + 1).to_string());
                let sent = out.push("out", next).with_state("last", last + 1).await;
                assert!(sent.is_ok() || disk.crashed(), "write {n}: {sent:?}");
            }
            if graph.settled().await.is_err() {
                graph.restart().await?;
            }
            let processed = graph.sent("big-orders");
            let mut processed: Vec<_> = processed.iter().map(Change::id).collect();
            processed.dedup();
            assert_eq!(processed, ["1", "2", "3"], "write {n}");
            assert_eq!(counts(&graph, "email"), [1, 2, 3], "write {n}");
            if disk.writes() - before < n {
                assert!(n > 8, "the run has {n} writes");
                break;
            }
        }
    }
    Ok(())
}

/// The next process ends too, at each write of its start. The store has the second order, and not
/// the count of it.
#[tokio::test]
async fn l4_a_crash_while_the_next_process_begins() -> Result<()> {
    for crash in CRASHES {
        for n in 1.. {
            let graph = started(0).await?;
            sends(&graph, "1").await?;
            let disk = graph.script("disk");
            disk.crash_at_write(2);
            // The crash can be there before the answer.
            let _ = graph.send("orders", order("2")).await;
            disk.wait_crash().await?;

            crash(&disk, n);
            let began = graph.restart().await;
            if !disk.crashed() {
                began?;
                assert!(n > 5, "the start has fewer than {n} writes");
                break;
            }
            assert!(began.is_err(), "write {n}");
            graph.restart().await?;
            assert_eq!(counts(&graph, "email"), [1, 2], "write {n}");
            sends(&graph, "3").await?;
            assert_eq!(counts(&graph, "email"), [1, 2, 3], "write {n}");
        }
    }
    Ok(())
}

/// `email` is in its first step, and has all the other counts before it.
#[tokio::test]
async fn l4_a_reader_that_is_behind_gets_all_that_waits_for_it() -> Result<()> {
    let graph = started(0).await?;
    let _step = graph.script("email").hold_step();
    for id in 1..=20 {
        graph.send("orders", order(&id.to_string())).await?;
    }
    graph.script("big-orders").wait_records(20).await?;
    let disk = graph.script("disk");
    disk.crash_at_write(1);
    assert!(graph.send("orders", order("lost")).await.is_err());
    graph.restart().await?;
    let all: Vec<_> = (1..=20).collect();
    assert_eq!(counts(&graph, "email"), all);
    Ok(())
}

const MINUTE: Duration = Duration::from_secs(60);

/// Tells of an order a minute after it came.
#[derive(Settings)]
struct Reminds {}

#[component("example/reminds")]
impl ContinuousModel for Reminds {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.is_notice() {
            let due = record.changes().iter().map(Change::id);
            let orders: Changes = due.map(order).collect();
            step.push("out", orders)?;
            return Ok(());
        }
        let due = step.graph_time() + MINUTE;
        for order in record.changes() {
            step.notify_at("due", order.id(), due).await?;
        }
        Ok(())
    }
}

/// The notice is asked for, or sent, or its record processed, when the process ends.
#[tokio::test]
async fn c10_a_notice_comes_once_over_a_crash_at_any_write() -> Result<()> {
    for crash in CRASHES {
        for n in 1.. {
            let graph = TestGraph::of::<Reminds>(json!({})).logged().await?;
            let disk = graph.script("disk");
            let before = disk.writes();
            crash(&disk, n);
            let accepted = graph.send("in", order("1")).await.is_ok();
            if !accepted || graph.settled().await.is_err() {
                graph.restart().await?;
            }
            assert!(graph.sent("out").is_empty(), "write {n}");
            graph.advance(2 * MINUTE).await?;
            if graph.settled().await.is_err() {
                graph.restart().await?;
            }
            let sent = graph.sent("out");
            let mut told: Vec<_> = sent.iter().map(Change::id).collect();
            told.dedup();
            assert!(!accepted || told == ["1"], "write {n}: {told:?}");
            assert!(told.len() <= 1, "write {n}: {told:?}");
            if disk.writes() - before < n {
                assert!(n > 4, "the run has {n} writes");
                break;
            }
        }
    }
    Ok(())
}
