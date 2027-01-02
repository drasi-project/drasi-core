// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every example graph of `mcg.qnt`, replayed on the flow, and every example
//! graph of `graph_flow.qnt` and `unit_flow.qnt`, replayed on the flow with the
//! states of the components. The same for the logged graph: `lcg.qnt`, and
//! `graph_flow_logged.qnt` with the states.
//!
//! The runs are the files in `tests/runs`, or those in the folder that
//! `DRASI_FLOW_RUNS` names. `tests/runs/make_runs.py` writes both.

use std::collections::BTreeSet;
use std::path::PathBuf;

use drasi_graph_flow::{Action, Memory};

use crate::actions::text;
use crate::joint_run;
use crate::logged_run::{InMemory, Kind};
use crate::model_run::{replay, Payload, Tally};
use crate::random_scripts::Scripted;
use crate::random_states::Joined;

fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/runs")
}

/// The file of an example graph in the folder that the test reads.
fn runs(graph: &str) -> PathBuf {
    let folder = std::env::var_os("DRASI_FLOW_RUNS").map_or_else(committed, PathBuf::from);
    folder.join(format!("{graph}.json"))
}

macro_rules! example_graphs {
    ($graphs:ident, $kind:ty, $($graph:ident,)*) => {
        const $graphs: &[&str] = &[$(stringify!($graph),)*];

        $(
            #[test]
            fn $graph() {
                let Tally { runs, steps, refusals, actions, situations } = replay::<$kind>(&runs(stringify!($graph)));
                println!("{runs} runs, {steps} steps, {refusals} refused calls, {actions:?}, {situations:?}");
            }
        )*
    };
}

example_graphs! {
    GRAPHS, Memory,
    fanout,
    fanin,
    diamond,
    three_starts,
    switch_stop,
    switch_drain,
    late_start,
    failure_chain,
    failure_keeps_place,
    process_restart,
    two_ports,
    fanin_switch,
    fanin_drain,
    empty_middle,
    provider_middle,
    grow_before_push,
    resize,
    reduce,
}

example_graphs! {
    LOGGED_GRAPHS, InMemory<Payload>,
    logged_chain,
    logged_chain_zero,
    logged_fanout,
    logged_starts,
    logged_switch,
    logged_failure,
    logged_fanin,
    logged_resize,
    logged_reaction_behind,
    logged_reduce_behind,
}

macro_rules! example_graphs_with_states {
    ($graphs:ident, $kind:ty, $($graph:ident,)*) => {
        const $graphs: &[&str] = &[$(stringify!($graph),)*];

        $(
            #[test]
            fn $graph() {
                let joint_run::Tally { runs, steps, refusals, kinds, situations } =
                    joint_run::replay::<$kind>(&runs(stringify!($graph)));
                println!("{runs} runs, {steps} steps, {refusals} refused calls, {kinds:?}, {situations:?}");
            }
        )*
    };
}

example_graphs_with_states! {
    GRAPHS_WITH_STATES, Memory,
    graph_flow_start,
    graph_flow_stop,
    graph_flow_drain_stop,
    graph_flow_failure,
    graph_flow_stop_failure,
    graph_flow_remove,
    graph_flow_pause,
    graph_flow_pause_chain,
    graph_flow_remove_retry,
    graph_flow_chain,
    graph_flow_remove_drain,
    graph_flow_two_senders,
    graph_flow_short_cut,
    graph_flow_ways,
    graph_flow_ways_switch,
    graph_flow_ways_chain,
    graph_flow_ways_join,
    graph_flow_fan_in,
    graph_flow_empty_readers,
    graph_flow_empty_join,
    graph_flow_diamond,
    graph_flow_diamond_stop,
    graph_flow_diamond_remove,
    graph_flow_diamond_remove_together,
    graph_flow_diamond_remove_stops,
    graph_flow_diamond_replace,
    graph_flow_chain_stop,
    graph_flow_chain_failure,
    unit_flow_best_effort,
    unit_flow_all_or_nothing,
    unit_flow_chain,
    unit_flow_limit_finish,
    unit_flow_failure_finish,
    unit_flow_limit_and_failure,
    unit_flow_keeps,
    unit_flow_reader_keeps,
    unit_flow_keeps_finish,
    unit_flow_ways,
    unit_flow_empty_reader,
    unit_flow_removal,
    unit_flow_removal_join,
    unit_flow_removal_diamond,
    unit_flow_switch_and_removal,
    unit_flow_removal_failure,
    unit_flow_removal_ways,
    unit_flow_three_definitions,
}

example_graphs_with_states! {
    LOGGED_GRAPHS_WITH_STATES, InMemory<Payload>,
    graph_flow_logged_start,
    graph_flow_logged_stop,
    graph_flow_logged_drain_stop,
    graph_flow_logged_behind,
    graph_flow_logged_replace,
    graph_flow_logged_ways,
    graph_flow_logged_remove_failure,
    graph_flow_logged_short_cut,
    graph_flow_logged_failure,
    graph_flow_logged_chain,
    graph_flow_logged_empty_readers,
    graph_flow_logged_load_waits,
}

// The wider graphs of `tests/runs/wide_graphs.qnt`.

example_graphs! {
    WIDE_LOGGED_GRAPHS, InMemory<Payload>,
    logged_deep,
}

example_graphs_with_states! {
    WIDE_LOGGED_GRAPHS_WITH_STATES, InMemory<Payload>,
    graph_flow_logged_removals,
    graph_flow_logged_wide,
}

/// The one example graph that the design refuses (G8): two components that read each other.
const REFUSED: &str = "graph_flow_cycle";

#[test]
fn graph_flow_cycle() {
    joint_run::is_refused(&runs(REFUSED));
}

/// The example graphs of a model, in their order.
fn modules(model: &str) -> Vec<String> {
    modules_of(&format!("../lib/spec/{model}.qnt"), model)
}

fn modules_of(path: &str, model: &str) -> Vec<String> {
    text(path)
        .lines()
        .filter_map(|line| line.strip_prefix("module ")?.strip_suffix(" {"))
        .filter(|module| *module != model)
        .map(str::to_string)
        .collect()
}

#[test]
fn every_example_graph_of_the_models_is_replayed() {
    assert_eq!(GRAPHS, modules("mcg"));
    let mut with_states = modules("graph_flow");
    with_states.extend(modules("unit_flow"));
    with_states.retain(|module| module != REFUSED);
    assert_eq!(GRAPHS_WITH_STATES, with_states);
    assert_eq!(LOGGED_GRAPHS, modules("lcg"));
    assert_eq!(LOGGED_GRAPHS_WITH_STATES, modules("graph_flow_logged"));
    let wide = [WIDE_LOGGED_GRAPHS, WIDE_LOGGED_GRAPHS_WITH_STATES].concat();
    assert_eq!(wide, modules_of("tests/runs/wide_graphs.qnt", ""));
}

#[test]
fn the_committed_runs_take_every_action() {
    take_every_action::<Memory>(GRAPHS);
}

#[test]
fn the_committed_runs_take_every_action_of_the_logged_graph() {
    take_every_action::<InMemory<Payload>>(LOGGED_GRAPHS);
}

fn take_every_action<L: Scripted>(graphs: &[&str]) {
    let taken: BTreeSet<Action> = graphs
        .iter()
        .flat_map(|graph| replay::<L>(&committed().join(format!("{graph}.json"))).actions)
        .map(|(action, _)| action)
        .collect();
    assert_eq!(taken, L::ACTIONS.iter().copied().collect());
}

#[test]
fn the_committed_runs_take_every_step_with_states() {
    let taken = kinds_with_states::<Memory>(GRAPHS_WITH_STATES);
    let mut wanted: Vec<String> = joint_run::DATA
        .iter()
        .map(|action| action.model_name().to_string())
        .collect();
    for command in ["Start", "Stop", "Drain"] {
        wanted.push(format!("command {command}"));
    }
    for due in ["Nothing", "FailForItsError", "StopMayReturn"] {
        wanted.push(due.to_string());
    }
    for [flow, object, error] in [
        ["start", "", ""],
        ["stop", "", ""],
        ["drain", "", ""],
        ["", "gone", ""],
        ["", "new", ""],
        ["", "exchanged", ""],
        ["", "", "fail"],
        ["", "", "end"],
    ] {
        wanted.push(format!("follow [\"{flow}\",\"{object}\",\"{error}\"]"));
    }
    wanted.retain(|kind| !taken.contains(kind));
    assert!(wanted.is_empty(), "no run has {wanted:?}");
}

fn kinds_with_states<L: Joined>(graphs: &[&str]) -> BTreeSet<String> {
    graphs
        .iter()
        .flat_map(|graph| joint_run::replay::<L>(&committed().join(format!("{graph}.json"))).kinds)
        .collect()
}

/// The committed runs of the wider graphs have each situation that the graphs are there for.
#[test]
fn the_committed_runs_of_the_wide_graphs_have_their_situations() {
    let file = |graph: &&str| committed().join(format!("{graph}.json"));
    let alone = |graph| replay::<InMemory<Payload>>(&file(graph)).situations;
    let joined = |graph| joint_run::replay::<InMemory<Payload>>(&file(graph)).situations;
    let deep: Vec<_> = WIDE_LOGGED_GRAPHS.iter().map(alone).collect();
    let states: Vec<_> = WIDE_LOGGED_GRAPHS_WITH_STATES.iter().map(joined).collect();
    println!("{deep:?}, {states:?}");
    let wanted_of_the_flow = [
        "`process` waits (L6)",
        "`resize` waits (L6)",
        "a crash that takes a step back",
        "a crash with a Source Time",
        "a crash with a reader in error",
        "a crash with late records",
    ];
    let wanted_with_states = [
        "a crash after a failure for an error",
        "a crash that takes a step back",
        "a crash while \"drain\" is due",
        "a crash while \"erased\" is due",
        "a crash while \"fail\" is due",
        "a crash while \"gone\" is due",
        "a crash while \"new\" is due",
        "a crash while \"stop\" is due",
        "a crash with a Source Time",
        "a crash with a reader in error",
        "a removal takes records out of a buffer",
        "begin",
        "command",
        "tick",
    ];
    for (found, wanted) in [
        (deep, &wanted_of_the_flow[..]),
        (states, &wanted_with_states[..]),
    ] {
        for what in wanted {
            let has = found
                .iter()
                .any(|situations| situations.contains_key(*what));
            assert!(has, "no committed run has {what}");
        }
    }
}

/// No example graph of `graph_flow_logged.qnt` has a start command or a join with a window.
#[test]
fn the_committed_runs_take_every_step_with_states_of_the_logged_graph() {
    let taken = kinds_with_states::<InMemory<Payload>>(LOGGED_GRAPHS_WITH_STATES);
    let mut wanted: Vec<String> = joint_run::DATA
        .iter()
        .chain(InMemory::<Payload>::OWN)
        .filter(|action| **action != Action::Tick)
        .map(|action| action.model_name().to_string())
        .collect();
    for command in ["Stop", "Drain"] {
        wanted.push(format!("command {command}"));
    }
    for [flow, object, error] in [
        ["start", "", ""],
        ["stop", "", ""],
        ["drain", "", ""],
        ["", "gone", ""],
        ["", "new", ""],
        ["", "erased", ""],
        ["", "", "fail"],
        ["", "", "end"],
    ] {
        wanted.push(format!("follow [\"{flow}\",\"{object}\",\"{error}\"]"));
    }
    wanted.retain(|kind| !taken.contains(kind));
    assert!(wanted.is_empty(), "no run has {wanted:?}");
}
