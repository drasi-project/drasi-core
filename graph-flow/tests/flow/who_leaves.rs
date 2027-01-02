// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P5, G5: a component that leaves the graph for good. Once it is off it holds no reader back,
//! and neither does a reader of it that has stopped because of that. A test does what the graph
//! does: it says first that a component leaves, and then stops it.

use std::collections::BTreeSet;

use drasi_graph_flow::{
    ComponentDefinition, ComponentId, Connection, Doing, Due, Graph, GraphFlow, Lifecycle, Logged,
    Logging, Start, Stored,
};

use crate::states::{definition, from, Host, DRAIN};

const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const RETURNS: ComponentId = ComponentId(2);
const ALL_ORDERS: ComponentId = ComponentId(3);

/// `orders` feeds `big-orders`, and `all-orders` reads `big-orders` and `returns`. All are
/// Running.
fn running(also: &[Connection]) -> Host {
    let components = [&[4][..], &[4], &[4], &[]].map(definition).to_vec();
    let connections = [
        from(ORDERS, BIG_ORDERS),
        from(BIG_ORDERS, ALL_ORDERS),
        from(RETURNS, ALL_ORDERS),
    ];
    let connections = connections.into_iter().chain(also.iter().copied());
    let graph = Graph::new(components, connections).expect("a graph");
    let mut host = Host::new(GraphFlow::new(graph).expect("a graph with states"));
    for c in [ORDERS, RETURNS, BIG_ORDERS, ALL_ORDERS] {
        host.begins(c);
    }
    host
}

/// The graph begins to remove the component, and stops it.
fn removes(host: &mut Host, c: ComponentId) {
    host.flow.leaves(c).expect("it leaves");
    host.stops(c);
}

fn doing(host: &Host, c: ComponentId) -> Doing {
    host.flow.flow().doing(c).expect("a component")
}

#[test]
fn g5_a_reader_of_two_removed_senders_gets_the_output_of_both() {
    let mut host = running(&[]);
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    removes(&mut host, BIG_ORDERS);
    // `returns` sends one more record when `big-orders` is off already.
    host.push(RETURNS, 2);
    removes(&mut host, RETURNS);
    assert_eq!(host.finishes(ALL_ORDERS), [1, 2]);
}

#[test]
fn g5_a_reader_of_a_removed_sender_and_of_its_reader_gets_the_output_of_both() {
    let mut host = running(&[from(ORDERS, ALL_ORDERS)]);
    host.push(ORDERS, 1);
    removes(&mut host, ORDERS);
    // `big-orders` is stopped with a drain, because its sender leaves. It sends its last record
    // when `orders` is off already.
    assert_eq!(host.goes(BIG_ORDERS, DRAIN), Due::Nothing);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    host.stops(BIG_ORDERS);
    host.push(RETURNS, 2);
    assert_eq!(host.finishes(ALL_ORDERS), [1, 1, 2]);
}

#[test]
fn p5_a_removed_component_that_was_at_rest_lets_a_waiting_reader_go_on() {
    let mut host = running(&[]);
    host.stops(BIG_ORDERS);
    host.push(RETURNS, 1);
    host.flow.hold(ALL_ORDERS).expect("it waits");
    host.flow.leaves(BIG_ORDERS).expect("it leaves");
    assert_eq!(doing(&host, ALL_ORDERS), Doing::Processes);
    assert_eq!(host.finishes(ALL_ORDERS), [1]);
}

#[test]
fn s1_a_component_that_leaves_holds_its_reader_until_it_is_off() {
    let mut host = running(&[]);
    host.stops(ORDERS);
    for c in [BIG_ORDERS, ALL_ORDERS] {
        host.flow.hold(c).expect("it waits");
    }
    host.flow.leaves(BIG_ORDERS).expect("it leaves");
    assert_eq!(doing(&host, ALL_ORDERS), Doing::Waits);
    host.stops(BIG_ORDERS);
    assert_eq!(doing(&host, ALL_ORDERS), Doing::Processes);
}

#[test]
fn p5_a_component_that_stays_after_all_holds_its_reader() {
    let mut host = running(&[]);
    removes(&mut host, BIG_ORDERS);
    host.flow.stays(BIG_ORDERS).expect("it stays");
    host.push(RETURNS, 1);
    assert!(host.finishes(ALL_ORDERS).is_empty());
}

/// `orders` is removed and added again, so `big-orders` has lost its place on it.
#[test]
fn g5_b7_a_reader_of_a_sender_that_came_back_holds_nobody_until_it_restarts() {
    let mut host = running(&[]);
    removes(&mut host, ORDERS);
    let gone = host.report(ORDERS, Lifecycle::NotInGraph, None);
    assert_eq!(gone, Due::Nothing);
    host.begins(ORDERS);
    assert!(!host.state(ORDERS).leaves);
    host.push(RETURNS, 1);
    assert_eq!(host.finishes(ALL_ORDERS), [1]);
    host.flow.restart(BIG_ORDERS).expect("a complete restart");
    assert!(!host.state(BIG_ORDERS).leaves);
}

/// It has still to finish what waits for it, and that is earlier than what `returns` sends.
#[test]
fn g4_a_paused_component_holds_its_reader_also_when_its_sender_leaves() {
    let mut host = running(&[]);
    host.push(ORDERS, 1);
    assert_eq!(host.goes(BIG_ORDERS, Lifecycle::AtRest), Due::Nothing);
    removes(&mut host, ORDERS);
    host.push(RETURNS, 2);
    assert!(host.finishes(ALL_ORDERS).is_empty());
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    host.stops(BIG_ORDERS);
    assert_eq!(host.finishes(ALL_ORDERS), [1, 2]);
}

/// One that loads its starting data has not begun, and holds its reader until it has done so.
#[test]
fn g5_a_reader_that_loads_while_its_sender_leaves_holds_its_reader_until_it_has_begun() {
    let loads = ComponentDefinition {
        start: Start::FromProvider,
        ..definition(&[1])
    };
    let components = vec![definition(&[1]), loads];
    let graph = Graph::new(components, [from(ORDERS, BIG_ORDERS)]).expect("a graph");
    let mut host = Host::new(GraphFlow::new(graph).expect("a graph with states"));
    host.begins(ORDERS);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    host.flow.open_streams(BIG_ORDERS).expect("the load begins");
    removes(&mut host, ORDERS);
    assert!(!host.state(BIG_ORDERS).leaves);
    host.flow.finish_load(BIG_ORDERS).expect("the load ends");
    assert!(host.state(BIG_ORDERS).leaves);
}

/// L2: here the first write of the graph is on its way to the store.
#[test]
fn l2_no_component_begins_to_leave_in_the_middle_of_an_action() {
    let graph = Graph::new(vec![definition(&[1])], []).expect("a graph");
    let logging = Logging {
        ahead: 1,
        reactions: BTreeSet::new(),
    };
    let nothing = Stored::default();
    let mut flow: GraphFlow<u64, Logged<u64>> =
        GraphFlow::logged(graph, logging, &nothing, 0, &BTreeSet::new()).expect("a logged graph");
    let waits = flow.leaves(ORDERS);
    assert!(waits.is_err_and(|error| error.waits_for_the_store()));
    let write = flow.next_write().expect("the graph at first").number;
    flow.store(write).expect("the store has it");
    assert_eq!(flow.leaves(ORDERS), Ok(()));
}
