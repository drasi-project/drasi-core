// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plain test for each rule of `lib/spec/rules/computation-graph.md` that
//! the actions of the flow carry. The name of a test begins with its rule.

use std::num::NonZeroUsize;
use std::sync::Arc;

use drasi_graph_flow::{
    Action, Command, ComponentDefinition, ComponentId, ComponentState, Connection, Doing, Flow,
    FlowError, Graph, GraphError, Output, Phase, Place, PortId, Reading, Reason, Start, Switch,
    Ticket,
};

/// `orders` feeds `big-orders`, which feeds `email`.
const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const EMAIL: ComponentId = ComponentId(2);

/// In the fan-out `audit` reads `orders` beside `big-orders`.
const AUDIT: ComponentId = ComponentId(2);

/// `left` and `right` feed `joined`.
const LEFT: ComponentId = ComponentId(0);
const RIGHT: ComponentId = ComponentId(1);
const JOINED: ComponentId = ComponentId(2);

/// The payload is the number that a test gives a change.
type Change = Arc<u64>;

fn size(size: usize) -> NonZeroUsize {
    NonZeroUsize::new(size).expect("a size that is not zero")
}

fn component(ports: &[usize]) -> ComponentDefinition {
    ComponentDefinition {
        start: Start::FromInputs,
        switched_on: true,
        grows_before_push: false,
        window: 0,
        read_ahead: size(1),
        ports: ports.iter().map(|records| size(*records)).collect(),
    }
}

fn port(component: ComponentId, port: usize) -> PortId {
    PortId { component, port }
}

/// The connection of a reader to the first OUT port of a sender.
fn from(sender: ComponentId, reader: ComponentId) -> Connection {
    Connection {
        from: port(sender, 0),
        reader,
    }
}

fn flow(components: Vec<ComponentDefinition>, connections: &[Connection]) -> Flow<Change> {
    let graph = Graph::new(components, connections.iter().copied()).expect("a graph");
    Flow::new(graph)
}

fn chain_of(components: Vec<ComponentDefinition>) -> Flow<Change> {
    flow(
        components,
        &[from(ORDERS, BIG_ORDERS), from(BIG_ORDERS, EMAIL)],
    )
}

/// The chain, with a buffer of `records` records at `orders` and at `big-orders`. Every component has started.
fn chain(records: usize) -> Flow<Change> {
    let mut flow = chain_of(vec![
        component(&[records]),
        component(&[records]),
        component(&[]),
    ]);
    load(&mut flow, BIG_ORDERS);
    load(&mut flow, EMAIL);
    flow
}

/// `orders` with two readers, `big-orders` and `audit`, which have started.
fn fan_out(records: usize) -> Flow<Change> {
    let mut flow = flow(
        vec![component(&[records]), component(&[]), component(&[])],
        &[from(ORDERS, BIG_ORDERS), from(ORDERS, AUDIT)],
    );
    load(&mut flow, BIG_ORDERS);
    load(&mut flow, AUDIT);
    flow
}

/// `left` and `right` with one reader, `joined`, which has started.
fn fan_in(records: usize, window: u64) -> Flow<Change> {
    let joined = ComponentDefinition {
        window,
        read_ahead: size(2),
        ..component(&[])
    };
    let mut flow = flow(
        vec![component(&[records]), component(&[records]), joined],
        &[from(LEFT, JOINED), from(RIGHT, JOINED)],
    );
    load(&mut flow, JOINED);
    flow
}

fn load(flow: &mut Flow<Change>, component: ComponentId) {
    flow.open_streams(component).expect("the streams open");
    flow.finish_load(component).expect("the load ends");
}

/// The source sends one change to each of its OUT ports.
fn push(flow: &mut Flow<Change>, source: ComponentId, source_time: u64) {
    flow.create(source, source_time, to_each_port(flow, source, source_time))
        .expect("the source takes a change");
}

fn to_each_port(flow: &Flow<Change>, component: ComponentId, change: u64) -> Vec<Output<Change>> {
    let ports = flow.graph().ports().filter(|p| p.component == component);
    ports
        .map(|p| Output {
            port: p.port,
            payload: Arc::new(change),
        })
        .collect()
}

fn take(flow: &mut Flow<Change>, component: ComponentId) -> Ticket {
    let next = flow.next_to_take(component).expect("a record to take");
    flow.take(next).expect("the join takes it")
}

/// The component takes one record, processes it and sends it on. The change that it processed.
fn step(flow: &mut Flow<Change>, component: ComponentId) -> u64 {
    take(flow, component);
    process(flow, component)
}

fn process(flow: &mut Flow<Change>, component: ComponentId) -> u64 {
    let next = flow.next_record(component).expect("a record to process");
    let (change, ticket) = (*next.record.payload, next.ticket);
    flow.process(ticket, to_each_port(flow, component, change))
        .expect("the component processes it");
    change
}

/// The component processes all that it may process now.
fn finish(flow: &mut Flow<Change>, component: ComponentId) -> Vec<u64> {
    let mut done = Vec::new();
    while flow.next_to_take(component).is_some() {
        done.push(step(flow, component));
    }
    done
}

fn state(flow: &Flow<Change>, component: ComponentId) -> &ComponentState {
    &flow.world().components[component.0]
}

fn reading(flow: &Flow<Change>, connection: Connection) -> Reading {
    let at = flow
        .graph()
        .connections()
        .position(|k| k == connection)
        .expect("a connection of the graph");
    flow.world().readings[at]
}

/// The changes in the buffer of a component's first OUT port.
fn buffered(flow: &Flow<Change>, component: ComponentId) -> Vec<u64> {
    let at = flow
        .graph()
        .ports()
        .position(|p| p == port(component, 0))
        .expect("a port of the graph");
    let records = &flow.world().buffers[at].records;
    records.iter().map(|record| *record.payload).collect()
}

fn doing(flow: &Flow<Change>, component: ComponentId) -> Doing {
    flow.doing(component).expect("a component of the graph")
}

fn refused<T>(action: Action, reason: Reason) -> Result<T, FlowError> {
    Err(FlowError::Refused { action, reason })
}

// ---- C: a component and its data

#[test]
fn c1_an_out_port_has_many_readers_and_an_in_port_reads_one() {
    let mut flow = fan_out(2);
    push(&mut flow, ORDERS, 1);
    assert_eq!(step(&mut flow, BIG_ORDERS), 1);
    assert_eq!(step(&mut flow, AUDIT), 1);
    let repeated = from(ORDERS, BIG_ORDERS);
    assert_eq!(
        Graph::new(vec![component(&[1]), component(&[])], [repeated, repeated]),
        Err(GraphError::Repeated(repeated))
    );
}

#[test]
fn c2_a_record_is_stored_once() {
    let mut flow = fan_out(2);
    let payload = Arc::new(7);
    let output = Output {
        port: 0,
        payload: Arc::clone(&payload),
    };
    flow.create(ORDERS, 1, vec![output]).expect("a change");
    take(&mut flow, BIG_ORDERS);
    take(&mut flow, AUDIT);
    // One is here, and one is in the buffer: neither reader has a copy.
    assert_eq!(Arc::strong_count(&payload), 2);
    let read = |c| &flow.next_record(c).expect("a record").record.payload;
    assert!(std::ptr::eq(read(BIG_ORDERS), read(AUDIT)));
}

#[test]
fn c2_a_record_leaves_the_buffer_when_every_reader_is_past_it() {
    let mut flow = fan_out(3);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1, 2]);
    assert_eq!(buffered(&flow, ORDERS), [1, 2]);
    step(&mut flow, AUDIT);
    assert_eq!(buffered(&flow, ORDERS), [2]);
    step(&mut flow, AUDIT);
    assert!(buffered(&flow, ORDERS).is_empty());
}

#[test]
fn c5_the_join_takes_the_earliest_source_time_of_its_senders() {
    let mut flow = fan_in(2, 0);
    push(&mut flow, LEFT, 4);
    push(&mut flow, RIGHT, 2);
    push(&mut flow, RIGHT, 3);
    assert_eq!(
        flow.take(from(LEFT, JOINED)),
        refused(Action::Take, Reason::NotNext)
    );
    assert_eq!(finish(&mut flow, JOINED), [2, 3, 4]);
}

#[test]
fn c5_the_join_keeps_the_order_of_a_sender_over_two_ports() {
    let ports = [port(ORDERS, 0), port(ORDERS, 1)];
    let mut flow = flow(
        vec![component(&[4, 4]), component(&[])],
        &ports.map(|from| Connection {
            from,
            reader: BIG_ORDERS,
        }),
    );
    load(&mut flow, BIG_ORDERS);
    let send = |port| {
        vec![Output {
            port,
            payload: Arc::new(0),
        }]
    };
    // The second step goes to port 0 and has the earlier Source Time. The first step still goes first.
    flow.create(ORDERS, 9, send(1)).expect("a change");
    flow.create(ORDERS, 5, send(0)).expect("a change");
    take(&mut flow, BIG_ORDERS);
    let first = flow.next_record(BIG_ORDERS).expect("a record");
    assert_eq!((first.connection.from, first.record.step), (ports[1], 1));
}

#[test]
fn c5_the_join_waits_its_window_for_a_sender_that_lags() {
    let mut flow = fan_in(2, 2);
    push(&mut flow, LEFT, 4);
    assert_eq!(flow.next_to_take(JOINED), None);
    flow.tick().expect("the join waits");
    assert_eq!(flow.next_to_take(JOINED), None);
    flow.tick().expect("the join waits");
    assert_eq!(
        flow.tick(),
        refused(Action::Tick, Reason::TimeChangesNothing)
    );
    assert_eq!(flow.next_to_take(JOINED), Some(from(LEFT, JOINED)));
}

/// The records of `right` that came at one moment go on together, after one window.
#[test]
fn c5_records_that_arrived_together_wait_one_window_together() {
    let mut flow = fan_in(4, 2);
    for time in [1, 2, 3] {
        push(&mut flow, RIGHT, time);
    }
    assert_eq!(flow.tick_by(9), Ok(2));
    assert_eq!(finish(&mut flow, JOINED), [1, 2, 3]);
}

/// `right` sends in each tick, and `left` is quiet: each record waits one window, and not
/// one after the other.
#[test]
fn c5_a_record_waits_one_window_from_its_arrival() {
    let mut flow = fan_in(5, 3);
    for now in 0..20 {
        push(&mut flow, RIGHT, now);
        let done = finish(&mut flow, JOINED);
        assert_eq!(done, now.checked_sub(3).into_iter().collect::<Vec<_>>());
        flow.tick().expect("the join waits");
    }
}

/// `left` and `right` have a record and `audit` lags. Their first record has been there for its
/// window, so the join goes on, and takes the one with the earliest Source Time.
#[test]
fn c5_the_join_goes_on_when_one_of_its_records_has_been_there_for_the_window() {
    let reader = ComponentId(3);
    let joined = ComponentDefinition {
        window: 3,
        ..component(&[])
    };
    let sources = vec![component(&[2]); 3];
    let mut flow = flow(
        [sources, vec![joined]].concat(),
        &[0, 1, 2].map(|sender| from(ComponentId(sender), reader)),
    );
    load(&mut flow, reader);
    push(&mut flow, LEFT, 9);
    assert_eq!(flow.tick_by(2), Ok(2));
    push(&mut flow, RIGHT, 5);
    assert_eq!(flow.next_to_take(reader), None);
    flow.tick().expect("the record of `right` is young");
    assert_eq!(step(&mut flow, reader), 5);
    // The record of `left` is still there, and its window is over.
    assert_eq!(step(&mut flow, reader), 9);
}

/// Time passes for the next record also while the inside buffer is full, so while `joined` is in a step.
#[test]
fn c5_a_record_gets_older_while_its_reader_is_in_a_step() {
    let joined = ComponentDefinition {
        window: 4,
        ..component(&[])
    };
    let mut flow = flow(
        vec![component(&[2]), component(&[2]), joined],
        &[from(LEFT, JOINED), from(RIGHT, JOINED)],
    );
    load(&mut flow, JOINED);
    push(&mut flow, RIGHT, 1);
    flow.tick().expect("the join waits");
    push(&mut flow, RIGHT, 2);
    assert_eq!(flow.tick_by(3), Ok(3));
    take(&mut flow, JOINED);
    // Then nothing changes with time any more, until the next record.
    assert_eq!(flow.tick_by(9), Ok(1));
    assert_eq!(
        flow.tick(),
        refused(Action::Tick, Reason::TimeChangesNothing)
    );
    assert_eq!(process(&mut flow, JOINED), 1);
    assert_eq!(step(&mut flow, JOINED), 2);
}

/// Time in which `joined` did not work does not count: `left` has one window after it.
#[test]
fn c5_the_window_counts_from_when_the_reader_works_again() {
    let mut flow = fan_in(4, 3);
    push(&mut flow, RIGHT, 5);
    assert_eq!(flow.tick_by(2), Ok(2));
    flow.command(JOINED, Command::Stop).expect("a stop");
    flow.command(JOINED, Command::Start).expect("a start");
    assert_eq!(state(&flow, JOINED).worked, 0);
    assert_eq!(flow.world().age(1, 1), 2);
    assert_eq!(flow.tick_by(2), Ok(2));
    assert_eq!(flow.next_to_take(JOINED), None);
    push(&mut flow, LEFT, 4);
    assert_eq!(step(&mut flow, JOINED), 4);
    // `left` lags again. One tick of the window is left.
    assert_eq!(flow.tick_by(9), Ok(1));
    assert_eq!(finish(&mut flow, JOINED), [5]);
    assert_eq!(state(&flow, JOINED).lates, 0);
}

/// Three joins with windows of 7, 4 and 0 ticks; two of them wait from different
/// moments, or for records of different ages. The numbers of the actions are a part of a flow, so they are equal too.
#[test]
fn c5_many_ticks_in_one_call_are_the_same_as_one_after_the_other() {
    let joins = [7, 4, 0].map(|window| ComponentDefinition {
        window,
        read_ahead: size(2),
        ..component(&[])
    });
    let mut components = vec![component(&[9]), component(&[9])];
    components.extend(joins);
    let readers = [2, 3, 4].map(ComponentId);
    let connections = readers.map(|r| [from(LEFT, r), from(RIGHT, r)]).concat();
    let mut flow = flow(components, &connections);
    for reader in readers {
        load(&mut flow, reader);
    }
    push(&mut flow, LEFT, 4);
    let mut worlds = vec![flow.clone()];
    // The first join has waited 3 of its 7 ticks when the second one begins.
    let mut later = flow.clone();
    later.command(readers[1], Command::Stop).expect("a stop");
    assert_eq!(later.tick_by(3), Ok(3));
    later.command(readers[1], Command::Start).expect("a start");
    worlds.push(later);
    // The first join waits 3 more ticks for a record of 4 ticks, and the second one 2 more for one of 2.
    let mut aged = flow;
    assert_eq!(aged.tick_by(2), Ok(2));
    push(&mut aged, LEFT, 5);
    assert_eq!(aged.tick_by(2), Ok(2));
    assert_eq!(step(&mut aged, readers[1]), 4);
    assert_eq!([1, 2].map(|number| aged.world().age(0, number)), [4, 2]);
    assert_eq!(readers.map(|r| state(&aged, r).worked), [4, 4, 0]);
    worlds.push(aged);
    for (world, longest) in worlds.into_iter().zip([7, 4, 5]) {
        let mut single = world.clone();
        for n in 0..=10 {
            let mut together = world.clone();
            assert_eq!(together.tick_by(n), Ok(n.min(longest)), "{n}");
            assert_eq!(together, single, "{n}");
            assert_eq!(single.tick().is_ok(), n < longest);
        }
        let mut world = single;
        let none = Err(FlowError::Refused {
            action: Action::Tick,
            reason: Reason::TimeChangesNothing,
        });
        assert_eq!((world.tick_by(0), world.tick_by(1)), (Ok(0), none));
    }
}

#[test]
fn c5_the_join_does_not_wait_when_every_sender_has_a_record() {
    let mut flow = fan_in(2, 2);
    push(&mut flow, LEFT, 4);
    push(&mut flow, RIGHT, 2);
    // No time has passed for it.
    assert_eq!(state(&flow, JOINED).worked, 0);
    assert_eq!(step(&mut flow, JOINED), 2);
}

#[test]
fn c5_a_late_record_is_delivered_marked_and_counted() {
    let mut flow = fan_in(2, 0);
    push(&mut flow, LEFT, 4);
    step(&mut flow, JOINED);
    push(&mut flow, RIGHT, 2);
    take(&mut flow, JOINED);
    assert!(flow.next_record(JOINED).expect("a record").late);
    assert_eq!(process(&mut flow, JOINED), 2);
    assert_eq!(state(&flow, JOINED).lates, 1);
    assert_eq!(state(&flow, JOINED).passed, 4);
}

#[test]
fn c5_the_component_processes_from_the_inside_buffer_only() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    assert_eq!(flow.next_record(BIG_ORDERS), None);
    let ticket = take(&mut flow, BIG_ORDERS);
    let next = flow.next_record(BIG_ORDERS).expect("a record");
    assert_eq!((next.ticket, next.record.number), (ticket, 1));
    push(&mut flow, ORDERS, 2);
    assert_eq!(
        flow.take(from(ORDERS, BIG_ORDERS)),
        refused(Action::Take, Reason::InsideBufferFull)
    );
}

#[test]
fn c6_a_step_is_one_transaction() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    let ticket = take(&mut flow, BIG_ORDERS);
    let before = flow.clone();
    let output = |port| Output {
        port,
        payload: Arc::new(1),
    };
    // A step that is refused leaves nothing, not the record that it sent well either.
    assert_eq!(
        flow.process(ticket, vec![output(0), output(0)]),
        Err(FlowError::TwoRecordsForOnePort(port(BIG_ORDERS, 0)))
    );
    assert_eq!(
        flow.process(ticket, vec![output(0), output(1)]),
        Err(FlowError::UnknownPort(port(BIG_ORDERS, 1)))
    );
    assert_eq!(flow, before);
    flow.process(ticket, vec![output(0)]).expect("one step");
    assert_eq!(reading(&flow, from(ORDERS, BIG_ORDERS)).done, 1);
    assert_eq!(state(&flow, BIG_ORDERS).steps, 1);
    assert_eq!(buffered(&flow, BIG_ORDERS), [1]);
}

#[test]
fn c6_a_step_can_send_nothing() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    let ticket = take(&mut flow, BIG_ORDERS);
    flow.process(ticket, Vec::new()).expect("one step");
    assert_eq!(state(&flow, BIG_ORDERS).steps, 1);
    assert!(buffered(&flow, BIG_ORDERS).is_empty());
}

#[test]
fn c8_a_record_has_the_source_time_of_its_change_and_its_own_graph_time() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 50);
    let now = flow.world().now;
    flow.failure(EMAIL).expect("a failure");
    assert_eq!(flow.world().now, now + 1);
    step(&mut flow, BIG_ORDERS);
    let sent = &flow.world().buffers[1].records[0];
    assert_eq!((sent.source_time, sent.graph_time), (50, now + 1));
}

// ---- S: a component that stops, fails or waits

#[test]
fn s1_a_reader_finishes_what_was_logged_before_and_then_waits() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    flow.failure(ORDERS).expect("a failure");
    assert_eq!(
        flow.hold(BIG_ORDERS),
        refused(Action::Hold, Reason::WorkLeft)
    );
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1]);
    flow.hold(BIG_ORDERS).expect("it waits");
    // The same now happens to its own reader.
    assert_eq!(finish(&mut flow, EMAIL), [1]);
    flow.hold(EMAIL).expect("it waits");
    assert_eq!(doing(&flow, EMAIL), Doing::Waits);
}

#[test]
fn s1_a_record_that_was_logged_after_the_notice_waits() {
    let mut flow = fan_in(3, 0);
    push(&mut flow, RIGHT, 1);
    flow.command(LEFT, Command::Stop).expect("a stop");
    push(&mut flow, RIGHT, 2);
    assert_eq!(finish(&mut flow, JOINED), [1]);
    flow.hold(JOINED).expect("it waits");
    assert_eq!(buffered(&flow, RIGHT), [2]);
    assert_eq!(state(&flow, JOINED).since, Some(flow.world().now));
}

#[test]
fn s2_a_component_works_again_when_all_its_senders_are_normal() {
    let mut flow = fan_in(3, 0);
    flow.command(LEFT, Command::Stop).expect("a stop");
    flow.failure(RIGHT).expect("a failure");
    flow.hold(JOINED).expect("it waits");
    flow.recover(RIGHT).expect("it comes back");
    assert_eq!(doing(&flow, JOINED), Doing::Waits);
    flow.command(LEFT, Command::Start).expect("a start");
    assert_eq!(doing(&flow, JOINED), Doing::Processes);
}

#[test]
fn s2_working_again_goes_down_the_graph() {
    let mut flow = chain(2);
    flow.failure(ORDERS).expect("a failure");
    flow.hold(BIG_ORDERS).expect("it waits");
    flow.hold(EMAIL).expect("it waits");
    flow.recover(ORDERS).expect("it comes back");
    assert_eq!(doing(&flow, EMAIL), Doing::Processes);
}

#[test]
fn s3_a_sender_never_waits_for_a_reader() {
    let mut flow = fan_out(1);
    push(&mut flow, ORDERS, 1);
    step(&mut flow, AUDIT);
    push(&mut flow, ORDERS, 2);
    // `big-orders` was not past the oldest record. `audit` was, and has its place.
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Failed);
    assert_eq!(
        flow.inputs_in_error(BIG_ORDERS),
        Ok(vec![from(ORDERS, BIG_ORDERS)])
    );
    assert_eq!(step(&mut flow, AUDIT), 2);
}

/// `big-orders` in each state that a reader can be in, with nothing processed.
#[test]
fn s3_every_reader_that_is_not_past_the_oldest_record_loses_its_place() {
    let cases: [(&str, fn(&mut Flow<Change>)); 4] = [
        ("slow", |_| {}),
        ("stopped", |flow| {
            flow.command(BIG_ORDERS, Command::Stop).expect("a stop");
        }),
        ("failed", |flow| {
            flow.failure(BIG_ORDERS).expect("a failure")
        }),
        ("read, not processed", |flow| {
            push(flow, ORDERS, 1);
            take(flow, BIG_ORDERS);
        }),
    ];
    for (name, before) in cases {
        let mut flow = chain(1);
        before(&mut flow);
        push(&mut flow, ORDERS, 2);
        push(&mut flow, ORDERS, 3);
        let reading = reading(&flow, from(ORDERS, BIG_ORDERS));
        assert_eq!(
            (reading.place, reading.in_error),
            (Place::Lost, true),
            "{name}"
        );
        assert!(state(&flow, BIG_ORDERS).inside.is_empty(), "{name}");
    }
}

#[test]
fn s3_a_reader_that_waits_can_lose_its_place() {
    let mut flow = fan_in(1, 0);
    flow.command(LEFT, Command::Stop).expect("a stop");
    flow.hold(JOINED).expect("it waits");
    push(&mut flow, RIGHT, 1);
    push(&mut flow, RIGHT, 2);
    assert_eq!(flow.inputs_in_error(JOINED), Ok(vec![from(RIGHT, JOINED)]));
}

#[test]
fn s3_only_a_person_starts_a_component_that_is_in_error() {
    let mut flow = chain(1);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    assert_eq!(
        flow.restart(BIG_ORDERS),
        refused(Action::Restart, Reason::InError)
    );
    // Its reader waits.
    flow.hold(EMAIL).expect("it waits");
    flow.start_again(BIG_ORDERS).expect("a person starts it");
    flow.restart(BIG_ORDERS).expect("it restarts completely");
    load(&mut flow, BIG_ORDERS);
    push(&mut flow, ORDERS, 3);
    assert_eq!(step(&mut flow, BIG_ORDERS), 3);
}

#[test]
fn s4_only_a_reader_that_processes_is_called_slow() {
    let mut flow = fan_out(1);
    flow.command(AUDIT, Command::Stop).expect("a stop");
    push(&mut flow, ORDERS, 1);
    let readers = flow.readers(port(ORDERS, 0)).expect("a port");
    let slow: Vec<ComponentId> = readers
        .iter()
        .filter(|reader| reader.slow)
        .map(|reader| reader.connection.reader)
        .collect();
    assert_eq!(slow, [BIG_ORDERS]);
}

#[test]
fn s5_a_component_that_failed_goes_on_from_where_it_was() {
    let mut flow = chain(3);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    step(&mut flow, BIG_ORDERS);
    take(&mut flow, BIG_ORDERS);
    flow.failure(BIG_ORDERS).expect("a failure");
    push(&mut flow, ORDERS, 3);
    flow.recover(BIG_ORDERS).expect("it comes back");
    assert_eq!(finish(&mut flow, BIG_ORDERS), [2, 3]);
    assert_eq!(state(&flow, BIG_ORDERS).steps, 3);
}

#[test]
fn s5_a_component_that_was_pushed_off_meanwhile_is_in_error() {
    let mut flow = chain(1);
    flow.command(BIG_ORDERS, Command::Stop).expect("a stop");
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    flow.command(BIG_ORDERS, Command::Start).expect("a start");
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Failed);
}

#[test]
fn s6_the_rule_applies_to_a_component_that_does_not_run_and_to_one_that_waits() {
    let mut flow = chain(2);
    assert_eq!(
        flow.hold(EMAIL),
        refused(Action::Hold, Reason::NoSenderCeased)
    );
    flow.failure(ORDERS).expect("a failure");
    flow.hold(BIG_ORDERS).expect("its sender has failed");
    flow.hold(EMAIL).expect("its sender waits");
}

#[test]
fn s7_a_sender_can_know_where_a_reader_is_and_what_it_does() {
    let mut flow = fan_out(3);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    step(&mut flow, BIG_ORDERS);
    flow.failure(AUDIT).expect("a failure");
    let readers = flow.readers(port(ORDERS, 0)).expect("a port");
    let known: Vec<_> = readers
        .iter()
        .map(|reader| (reader.connection.reader, reader.doing, reader.to_process))
        .collect();
    assert_eq!(
        known,
        [
            (BIG_ORDERS, Doing::Processes, Some(1)),
            (AUDIT, Doing::Failed, Some(2))
        ]
    );
}

#[test]
fn s8_a_reduce_drops_the_oldest_records() {
    let mut flow = fan_out(3);
    for change in 1..=3 {
        push(&mut flow, ORDERS, change);
    }
    step(&mut flow, AUDIT);
    step(&mut flow, AUDIT);
    flow.resize(port(ORDERS, 0), size(1)).expect("a reduce");
    assert_eq!(buffered(&flow, ORDERS), [3]);
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Failed);
    assert_eq!(step(&mut flow, AUDIT), 3);
}

#[test]
fn s8_a_larger_buffer_keeps_more() {
    let mut flow = chain(1);
    flow.resize(port(ORDERS, 0), size(2)).expect("a larger one");
    assert_eq!(
        flow.resize(port(ORDERS, 0), size(2)),
        refused(Action::Resize, Reason::SameSize)
    );
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1, 2]);
}

#[test]
fn s9_a_component_can_ask_before_a_push() {
    let mut flow = chain(1);
    assert_eq!(flow.would_lose(port(ORDERS, 0)), Ok(Vec::new()));
    push(&mut flow, ORDERS, 1);
    assert_eq!(
        flow.would_lose(port(ORDERS, 0)),
        Ok(vec![from(ORDERS, BIG_ORDERS)])
    );
}

#[test]
fn s9_a_component_that_grows_its_buffer_before_a_push_loses_no_reader() {
    let orders = ComponentDefinition {
        grows_before_push: true,
        ..component(&[1])
    };
    let mut flow = chain_of(vec![orders, component(&[1]), component(&[])]);
    // No reader has a place yet, so there is nothing to grow for.
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    assert_eq!(flow.world().buffers[0].size, 1);
    load(&mut flow, BIG_ORDERS);
    push(&mut flow, ORDERS, 3);
    push(&mut flow, ORDERS, 4);
    assert_eq!(flow.world().buffers[0].size, 2);
    assert_eq!(finish(&mut flow, BIG_ORDERS), [3, 4]);
}

// ---- B: how a component starts

fn starting(start: Start) -> Flow<Change> {
    let big_orders = ComponentDefinition {
        start,
        ..component(&[1])
    };
    let mut flow = chain_of(vec![component(&[1]), big_orders, component(&[])]);
    push(&mut flow, ORDERS, 1);
    flow
}

#[test]
fn b1_a_component_without_a_bootstrap_starts_empty() {
    let mut flow = starting(Start::Empty);
    assert_eq!(
        flow.open_streams(BIG_ORDERS),
        refused(Action::OpenStreams, Reason::OtherStart)
    );
    flow.begin(BIG_ORDERS).expect("it begins");
    push(&mut flow, ORDERS, 2);
    assert_eq!(finish(&mut flow, BIG_ORDERS), [2]);
}

#[test]
fn b2_a_component_loads_from_its_inputs() {
    let mut flow = starting(Start::FromInputs);
    assert_eq!(
        flow.begin(BIG_ORDERS),
        refused(Action::Begin, Reason::OtherStart)
    );
    flow.open_streams(BIG_ORDERS).expect("the streams open");
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Loads);
    assert_eq!(
        flow.take(from(ORDERS, BIG_ORDERS)),
        refused(Action::Take, Reason::NotStarted)
    );
    flow.finish_load(BIG_ORDERS).expect("the load ends");
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Processes);
}

#[test]
fn b3_a_component_with_a_provider_is_sent_data_only_after_its_load() {
    let mut flow = starting(Start::FromProvider);
    flow.open_streams(BIG_ORDERS).expect("the load begins");
    push(&mut flow, ORDERS, 2);
    assert!(buffered(&flow, ORDERS).is_empty());
    flow.finish_load(BIG_ORDERS).expect("the load ends");
    push(&mut flow, ORDERS, 3);
    assert_eq!(finish(&mut flow, BIG_ORDERS), [3]);
}

#[test]
fn b4_the_changes_after_the_state_come_the_normal_way() {
    let mut flow = starting(Start::FromInputs);
    flow.open_streams(BIG_ORDERS).expect("the streams open");
    // The state holds the first change. The second comes after it.
    assert_eq!(reading(&flow, from(ORDERS, BIG_ORDERS)).done, 1);
    push(&mut flow, ORDERS, 2);
    flow.finish_load(BIG_ORDERS).expect("the load ends");
    assert_eq!(finish(&mut flow, BIG_ORDERS), [2]);
}

#[test]
fn b5_a_reader_that_loads_keeps_its_position_and_its_sender_does_not_wait() {
    let mut flow = starting(Start::FromInputs);
    flow.open_streams(BIG_ORDERS).expect("the streams open");
    push(&mut flow, ORDERS, 2);
    assert_eq!(buffered(&flow, ORDERS), [2]);
    push(&mut flow, ORDERS, 3);
    // It has lost its place, and gives up the load.
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Failed);
    assert_eq!(state(&flow, BIG_ORDERS).phase, Phase::New);
    assert_eq!(
        flow.open_streams(BIG_ORDERS),
        refused(Action::OpenStreams, Reason::InError)
    );
}

/// `big-orders` has processed one change, was too slow for the third, and a person started it.
fn started_again() -> Flow<Change> {
    let mut flow = chain(1);
    push(&mut flow, ORDERS, 1);
    step(&mut flow, BIG_ORDERS);
    push(&mut flow, ORDERS, 2);
    push(&mut flow, ORDERS, 3);
    flow.start_again(BIG_ORDERS).expect("a person starts it");
    flow
}

#[test]
fn b6_a_complete_restart_throws_away_all_state() {
    let mut flow = started_again();
    assert_eq!(state(&flow, BIG_ORDERS).steps, 1);
    flow.restart(BIG_ORDERS).expect("it restarts completely");
    let after = state(&flow, BIG_ORDERS);
    assert_eq!((after.phase, after.steps, after.passed), (Phase::New, 0, 0));
    assert_eq!(reading(&flow, from(ORDERS, BIG_ORDERS)).place, Place::None);
    assert!(buffered(&flow, BIG_ORDERS).is_empty());
    load(&mut flow, BIG_ORDERS);
}

#[test]
fn b6_a_component_with_its_place_does_not_restart() {
    let mut flow = chain(1);
    assert_eq!(
        flow.restart(BIG_ORDERS),
        refused(Action::Restart, Reason::HasItsPlace)
    );
}

#[test]
fn b7_a_complete_restart_goes_on_down_the_graph() {
    let mut flow = started_again();
    flow.restart(BIG_ORDERS).expect("it restarts completely");
    flow.restart(EMAIL).expect("and so does its reader");
    assert_eq!(
        flow.open_streams(EMAIL),
        refused(Action::OpenStreams, Reason::SenderHasNoState)
    );
    load(&mut flow, BIG_ORDERS);
    load(&mut flow, EMAIL);
    push(&mut flow, ORDERS, 4);
    step(&mut flow, BIG_ORDERS);
    assert_eq!(step(&mut flow, EMAIL), 4);
}

// ---- F: the switch

#[test]
fn f1_data_flows_only_while_the_switch_is_on() {
    let big_orders = ComponentDefinition {
        switched_on: false,
        ..component(&[1])
    };
    let mut flow = chain_of(vec![component(&[1]), big_orders, component(&[])]);
    assert_eq!(
        flow.open_streams(BIG_ORDERS),
        refused(Action::OpenStreams, Reason::SwitchedOff)
    );
    flow.command(BIG_ORDERS, Command::Start).expect("a start");
    load(&mut flow, BIG_ORDERS);
    push(&mut flow, ORDERS, 1);
    flow.command(BIG_ORDERS, Command::Stop).expect("a stop");
    assert_eq!(
        flow.take(from(ORDERS, BIG_ORDERS)),
        refused(Action::Take, Reason::SwitchedOff)
    );
}

#[test]
fn f2_a_drain_processes_what_was_waiting_and_then_the_switch_is_off() {
    let mut flow = chain(3);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    flow.command(BIG_ORDERS, Command::Drain).expect("a drain");
    push(&mut flow, ORDERS, 3);
    assert_eq!(
        flow.finish_drain(BIG_ORDERS),
        refused(Action::FinishDrain, Reason::WorkLeft)
    );
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1, 2]);
    flow.finish_drain(BIG_ORDERS).expect("the drain is over");
    assert_eq!(state(&flow, BIG_ORDERS).switch, Switch::Off);
    assert_eq!(buffered(&flow, ORDERS), [3]);
}

#[test]
fn f3_a_push_with_the_switch_off_is_refused_with_the_reason() {
    let mut flow = chain(1);
    flow.command(ORDERS, Command::Stop).expect("a stop");
    let before = flow.clone();
    let outputs = to_each_port(&flow, ORDERS, 1);
    assert_eq!(
        flow.create(ORDERS, 1, outputs),
        refused(Action::Create, Reason::SwitchedOff)
    );
    assert_eq!(flow, before);
    flow.command(ORDERS, Command::Start).expect("a start");
    assert!(buffered(&flow, ORDERS).is_empty());
}

// ---- M: the memory graph

#[test]
fn m1_after_a_restart_of_the_process_every_component_starts_again() {
    let mut flow = chain(1);
    flow.resize(port(ORDERS, 0), size(2)).expect("a larger one");
    for change in 1..=3 {
        push(&mut flow, ORDERS, change);
    }
    flow.failure(EMAIL).expect("a failure");
    flow.restart_process().expect("the process starts again");
    assert_eq!(flow.inputs_in_error(BIG_ORDERS), Ok(Vec::new()));
    assert!(buffered(&flow, ORDERS).is_empty());
    assert_eq!(flow.world().buffers[0].size, 1);
    load(&mut flow, BIG_ORDERS);
    load(&mut flow, EMAIL);
    push(&mut flow, ORDERS, 4);
    assert_eq!(step(&mut flow, BIG_ORDERS), 4);
}

// ---- A: what completes the rules above

#[test]
fn a1_the_graph_time_of_a_record_is_that_of_its_push() {
    let mut flow = fan_in(3, 0);
    push(&mut flow, RIGHT, 1);
    flow.failure(LEFT).expect("a failure");
    push(&mut flow, RIGHT, 2);
    let times = flow.world().buffers[1].records.iter();
    let times: Vec<u64> = times.map(|record| record.graph_time).collect();
    let ceased = state(&flow, LEFT).since.expect("it has ceased");
    // The first was logged before `left` ceased, and the second was not.
    assert_eq!(times, [ceased - 1, ceased]);
}

#[test]
fn a2_a_record_that_was_only_read_stays_in_the_buffer() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    take(&mut flow, BIG_ORDERS);
    assert_eq!(buffered(&flow, ORDERS), [1]);
    process(&mut flow, BIG_ORDERS);
    assert!(buffered(&flow, ORDERS).is_empty());
}

#[test]
fn a3_nothing_is_kept_for_a_reader_that_has_not_started() {
    let mut flow = chain_of(vec![component(&[1]), component(&[1]), component(&[])]);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    assert!(buffered(&flow, ORDERS).is_empty());
    assert_eq!(doing(&flow, BIG_ORDERS), Doing::Starts);
}

#[test]
fn a6_the_output_begins_again_with_a_new_epoch_and_no_reader_is_in_error() {
    let mut flow = started_again();
    flow.restart(BIG_ORDERS).expect("it restarts completely");
    assert_eq!(state(&flow, BIG_ORDERS).epoch, 1);
    let reading = reading(&flow, from(BIG_ORDERS, EMAIL));
    assert_eq!((reading.place, reading.in_error), (Place::Lost, false));
    flow.restart(EMAIL).expect("it restarts by itself");
    load(&mut flow, BIG_ORDERS);
    load(&mut flow, EMAIL);
    push(&mut flow, ORDERS, 4);
    step(&mut flow, BIG_ORDERS);
    let sent = &flow.world().buffers[1].records[0];
    assert_eq!((sent.epoch, sent.number), (1, 1));
}

#[test]
fn a7_a_sender_that_waits_can_give_its_state_and_one_that_failed_cannot() {
    let mut flow = chain_of(vec![component(&[1]), component(&[1]), component(&[])]);
    let no_state = refused(Action::OpenStreams, Reason::SenderHasNoState);
    assert_eq!(flow.open_streams(EMAIL), no_state);
    load(&mut flow, BIG_ORDERS);
    flow.failure(ORDERS).expect("a failure");
    flow.hold(BIG_ORDERS).expect("it waits");
    load(&mut flow, EMAIL);
    let mut flow = chain_of(vec![component(&[1]), component(&[1]), component(&[])]);
    flow.failure(ORDERS).expect("a failure");
    assert_eq!(flow.open_streams(BIG_ORDERS), no_state);
}

#[test]
fn a8_a_load_goes_on_when_a_sender_waits_and_is_given_up_when_it_stops() {
    let mut flow = chain_of(vec![component(&[1]), component(&[1]), component(&[])]);
    load(&mut flow, BIG_ORDERS);
    flow.open_streams(EMAIL).expect("the streams open");
    flow.failure(ORDERS).expect("a failure");
    flow.hold(BIG_ORDERS).expect("it waits");
    assert_eq!(doing(&flow, EMAIL), Doing::Loads);
    flow.command(BIG_ORDERS, Command::Stop).expect("a stop");
    assert_eq!(state(&flow, EMAIL).phase, Phase::New);
    assert_eq!(reading(&flow, from(BIG_ORDERS, EMAIL)).place, Place::None);
}

#[test]
fn a8_a_reader_that_fails_gives_up_its_load() {
    let mut flow = starting(Start::FromProvider);
    flow.open_streams(BIG_ORDERS).expect("the load begins");
    flow.failure(BIG_ORDERS).expect("a failure");
    flow.recover(BIG_ORDERS).expect("it comes back");
    assert_eq!(
        flow.finish_load(BIG_ORDERS),
        refused(Action::FinishLoad, Reason::NotLoading)
    );
    load(&mut flow, BIG_ORDERS);
}

#[test]
fn a9_a_component_takes_its_position_at_the_end_when_it_is_ready() {
    for start in [Start::Empty, Start::FromProvider] {
        let mut flow = starting(start);
        push(&mut flow, ORDERS, 2);
        if start == Start::Empty {
            flow.begin(BIG_ORDERS).expect("it begins");
        } else {
            flow.open_streams(BIG_ORDERS).expect("the load begins");
            push(&mut flow, ORDERS, 3);
            flow.finish_load(BIG_ORDERS).expect("the load ends");
        }
        let reading = reading(&flow, from(ORDERS, BIG_ORDERS));
        assert_eq!(reading.place, Place::Placed);
        assert_eq!(reading.done, state(&flow, ORDERS).steps);
    }
}

#[test]
fn a10_a_provider_is_not_a_sender() {
    let mut flow = starting(Start::FromProvider);
    // A sender that has failed cannot give its state, and a load from a provider does not ask for it.
    flow.failure(ORDERS).expect("a failure");
    load(&mut flow, BIG_ORDERS);
    assert_eq!(flow.graph().connections().count(), 2);
    assert_eq!(flow.graph().ports().count(), 2);
}

#[test]
fn a11_a_component_that_stops_gives_back_what_it_had_read() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    take(&mut flow, BIG_ORDERS);
    flow.command(BIG_ORDERS, Command::Stop).expect("a stop");
    assert!(state(&flow, BIG_ORDERS).inside.is_empty());
    let given_back = reading(&flow, from(ORDERS, BIG_ORDERS));
    assert_eq!((given_back.done, given_back.read), (0, 0));
}

#[test]
fn a11_the_ticket_of_a_record_that_was_given_back_is_stale() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    let old = take(&mut flow, BIG_ORDERS);
    flow.command(BIG_ORDERS, Command::Stop).expect("a stop");
    flow.command(BIG_ORDERS, Command::Start).expect("a start");
    let before = flow.clone();
    let stale = Err(FlowError::StaleTicket(old));
    assert_eq!(flow.process(old, Vec::new()), stale);
    assert_eq!(flow, before);
    // The join takes the same record again, and only the new ticket is good.
    let new = take(&mut flow, BIG_ORDERS);
    assert_eq!(
        (old.connection(), old.number()),
        (new.connection(), new.number())
    );
    assert_eq!(flow.process(old, Vec::new()), stale);
    flow.process(new, Vec::new()).expect("one step");
    assert_eq!(
        flow.process(new, Vec::new()),
        Err(FlowError::StaleTicket(new))
    );
    assert_eq!(state(&flow, BIG_ORDERS).steps, 1);
}

#[test]
fn c5_records_that_were_read_ahead_are_processed_in_their_order() {
    let mut flow = fan_in(2, 0);
    push(&mut flow, LEFT, 1);
    push(&mut flow, LEFT, 2);
    let (first, second) = (take(&mut flow, JOINED), take(&mut flow, JOINED));
    assert_eq!(
        flow.process(second, Vec::new()),
        refused(Action::Process, Reason::NotNext)
    );
    flow.process(first, Vec::new()).expect("the first");
    flow.process(second, Vec::new()).expect("the second");
}

#[test]
fn a11_a_component_that_comes_back_finishes_what_was_logged_before_its_sender_ceased() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    flow.failure(BIG_ORDERS).expect("a failure");
    flow.command(ORDERS, Command::Stop).expect("a stop");
    flow.recover(BIG_ORDERS).expect("it comes back");
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1]);
    flow.hold(BIG_ORDERS).expect("it waits");
}

#[test]
fn a12_a_drain_is_over_at_once_where_there_is_nothing_to_finish() {
    let switch_after_a_drain = |flow: &mut Flow<Change>, component| {
        flow.command(component, Command::Drain).expect("a drain");
        state(flow, component).switch
    };
    // A source.
    let mut flow = chain(1);
    assert_eq!(switch_after_a_drain(&mut flow, ORDERS), Switch::Off);
    // A component that waits for a sender.
    flow.hold(BIG_ORDERS).expect("it waits");
    assert_eq!(switch_after_a_drain(&mut flow, BIG_ORDERS), Switch::Off);
    // A component without its starting data.
    let mut flow = starting(Start::FromInputs);
    assert_eq!(switch_after_a_drain(&mut flow, BIG_ORDERS), Switch::Off);
    // A component without its place.
    let mut flow = chain(1);
    push(&mut flow, ORDERS, 1);
    push(&mut flow, ORDERS, 2);
    assert_eq!(switch_after_a_drain(&mut flow, BIG_ORDERS), Switch::Off);
}

#[test]
fn a12_a_component_does_not_begin_to_wait_in_a_drain() {
    let mut flow = chain(2);
    flow.command(BIG_ORDERS, Command::Drain).expect("a drain");
    flow.failure(ORDERS).expect("a failure");
    assert_eq!(
        flow.hold(BIG_ORDERS),
        refused(Action::Hold, Reason::DrainIsOver)
    );
    flow.finish_drain(BIG_ORDERS).expect("the drain is over");
}

#[test]
fn a12_a_drain_keeps_its_limit_when_a_sender_ceases_later() {
    let mut flow = chain(3);
    push(&mut flow, ORDERS, 1);
    flow.command(BIG_ORDERS, Command::Drain).expect("a drain");
    push(&mut flow, ORDERS, 2);
    flow.failure(ORDERS).expect("a failure");
    // The second was logged before `orders` ceased, but after the drain was asked for.
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1]);
    flow.finish_drain(BIG_ORDERS).expect("the drain is over");
    assert_eq!(buffered(&flow, ORDERS), [2]);
}

#[test]
fn a12_a_start_ends_a_drain() {
    let mut flow = chain(2);
    flow.command(BIG_ORDERS, Command::Drain).expect("a drain");
    push(&mut flow, ORDERS, 1);
    assert_eq!(flow.next_to_take(BIG_ORDERS), None);
    flow.command(BIG_ORDERS, Command::Start).expect("a start");
    assert_eq!(finish(&mut flow, BIG_ORDERS), [1]);
}

#[test]
fn a13_after_a_restart_of_the_process_each_switch_is_as_the_user_left_it() {
    let mut flow = chain(2);
    push(&mut flow, ORDERS, 1);
    flow.command(BIG_ORDERS, Command::Drain).expect("a drain");
    flow.command(EMAIL, Command::Stop).expect("a stop");
    flow.restart_process().expect("the process starts again");
    let switches = [ORDERS, BIG_ORDERS, EMAIL].map(|c| state(&flow, c).switch);
    // The drain is over.
    assert_eq!(switches, [Switch::On, Switch::Off, Switch::Off]);
}

// ---- What a graph refuses

#[test]
fn k6_the_connections_of_a_graph_have_no_cycle() {
    let around = [from(ORDERS, BIG_ORDERS), from(BIG_ORDERS, ORDERS)];
    assert_eq!(
        Graph::new(vec![component(&[1]), component(&[1])], around),
        Err(GraphError::Cycle)
    );
}
