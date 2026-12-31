// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plain test for each rule of the logged graph (L1 to L4, L6, A14 to A16).
//! The name of a test begins with its rule. L5 is about a call that hands over
//! an object. The flow never gets one, so it has no test here.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use drasi_graph_flow::{
    Action, Buffer, Command, ComponentDefinition, ComponentId, Connection, FlowError, Graph,
    Logged, Logging, Output, Phase, Place, PortId, Reason, Start, Stored, StoredComponent, Switch,
    World,
};

use crate::states::{definition, from};
use crate::store::{Flow, Kept, MemoryStore};

type LoggedFlow = Flow<u64, Logged<u64>>;

/// `orders` feeds `big-orders`, which feeds `email`, a reaction.
const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const EMAIL: ComponentId = ComponentId(2);

fn records(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("a size that is not zero")
}

fn chain_graph(orders: ComponentDefinition, big_orders: ComponentDefinition) -> Graph {
    let connections = [from(ORDERS, BIG_ORDERS), from(BIG_ORDERS, EMAIL)];
    Graph::new(vec![orders, big_orders, definition(&[])], connections).expect("a graph")
}

fn chain_with(buffer: usize, ahead: usize, store: MemoryStore<u64>) -> LoggedFlow {
    let logging = Logging {
        ahead,
        reactions: BTreeSet::from([EMAIL]),
    };
    let graph = chain_graph(definition(&[buffer]), definition(&[buffer]));
    Flow::logged(graph, logging, store).expect("a logged graph")
}

/// The chain with its starting data, all of it stored.
fn chain(buffer: usize, ahead: usize) -> LoggedFlow {
    let mut flow = chain_with(buffer, ahead, MemoryStore::default());
    for c in [BIG_ORDERS, EMAIL] {
        load(&mut flow, c).expect("the load");
        store_all(&mut flow);
    }
    flow
}

fn load<L: Kept<u64>>(flow: &mut Flow<u64, L>, c: ComponentId) -> Result<(), FlowError> {
    flow.open_streams(c)?;
    flow.finish_load(c)
}

fn store_all(flow: &mut LoggedFlow) {
    while flow.log().line().len() > 0 {
        flow.store().expect("the store takes it");
    }
}

fn sent<L: Kept<u64>>(flow: &Flow<u64, L>, c: ComponentId, change: u64) -> Vec<Output<u64>> {
    let ports = flow.graph().ports().filter(|p| p.component == c);
    ports
        .map(|p| Output {
            port: p.port,
            payload: change,
        })
        .collect()
}

fn push<L: Kept<u64>>(flow: &mut Flow<u64, L>, change: u64) -> Result<(), FlowError> {
    let outputs = sent(flow, ORDERS, change);
    flow.create(ORDERS, change, outputs)
}

fn take<L: Kept<u64>>(flow: &mut Flow<u64, L>, c: ComponentId) -> Result<(), FlowError> {
    let connection = from(ComponentId(c.0 - 1), c);
    flow.take(connection).map(|_| ())
}

fn process<L: Kept<u64>>(flow: &mut Flow<u64, L>, c: ComponentId) -> Result<(), FlowError> {
    let next = flow.next_record(c).expect("a record to process");
    let (change, ticket) = (next.record.payload, next.ticket);
    let outputs = sent(flow, c, change);
    flow.process(ticket, outputs)
}

/// The component takes a record, processes it and sends it on.
fn step<L: Kept<u64>>(flow: &mut Flow<u64, L>, c: ComponentId) {
    take(flow, c).expect("a record to take");
    process(flow, c).expect("one step");
}

fn stored(flow: &LoggedFlow) -> &Stored<u64> {
    flow.log().store().stored()
}

fn stored_state(flow: &LoggedFlow, c: ComponentId) -> StoredComponent {
    stored(flow).components[&c]
}

/// The changes that the store has in the buffer of a component's OUT port.
fn stored_buffer(flow: &LoggedFlow, c: ComponentId) -> Vec<u64> {
    let port = PortId {
        component: c,
        port: 0,
    };
    let records = stored(flow).buffers[&port].records.iter();
    records.map(|record| record.payload).collect()
}

fn place<L: Kept<u64>>(flow: &Flow<u64, L>, k: Connection) -> Place {
    let at = flow.graph().connections().position(|x| x == k);
    flow.world().readings[at.expect("a connection")].place
}

fn refused(action: Action, reason: Reason) -> Result<(), FlowError> {
    Err(FlowError::Refused { action, reason })
}

// ---- L1, L2: the line of writes

#[test]
fn l1_a_step_goes_to_the_store_whole() {
    let mut flow = chain(2, 4);
    push(&mut flow, 1).expect("a push");
    flow.store().expect("the push is stored");
    step(&mut flow, BIG_ORDERS);
    let before = stored(&flow).clone();
    assert_eq!(flow.log().line().len(), 1);
    // The state, the position and what it sent are one write.
    let write = flow.log().line().next().expect("one step").clone();
    assert_eq!(write.components.len(), 1);
    assert_eq!(write.components[0].0, BIG_ORDERS);
    assert_eq!(write.components[0].1.steps, 1);
    assert_eq!(write.readings.len(), 1);
    assert_eq!(write.readings[0].1.done, 1);
    let sent = write
        .buffers
        .iter()
        .find(|b| b.port.component == BIG_ORDERS);
    assert_eq!(sent.expect("what it sent").records[0].payload, 1);
    assert_eq!(stored(&flow), &before);
    flow.store().expect("the step is stored");
    assert_eq!(stored_state(&flow, BIG_ORDERS).steps, 1);
    assert_eq!(stored_buffer(&flow, BIG_ORDERS), [1]);
    assert!(stored_buffer(&flow, ORDERS).is_empty());
}

#[test]
fn l1_the_steps_reach_the_store_in_the_order_they_happened() {
    let mut flow = chain(3, 4);
    push(&mut flow, 1).expect("a push");
    step(&mut flow, BIG_ORDERS);
    push(&mut flow, 2).expect("a push");
    step(&mut flow, BIG_ORDERS);
    let mut seen = Vec::new();
    while flow.store().is_ok() {
        let state = |c| stored_state(&flow, c).steps;
        seen.push((state(ORDERS), state(BIG_ORDERS)));
    }
    assert_eq!(seen, [(1, 0), (1, 1), (2, 1), (2, 2)]);
    assert_eq!(flow.store(), refused(Action::Store, Reason::NothingToStore));
}

/// The first record of `orders` has left its buffer when the store gets it.
#[test]
fn l1_the_store_gets_a_record_that_has_left_its_buffer() {
    let mut flow = chain(1, 4);
    push(&mut flow, 1).expect("a push");
    step(&mut flow, BIG_ORDERS);
    assert!(flow.world().buffers[0].records.is_empty());
    flow.store().expect("the push is stored");
    assert_eq!(stored_buffer(&flow, ORDERS), [1]);
}

#[test]
fn l2_a_step_that_would_leave_the_store_too_far_behind_waits() {
    let mut flow = chain(4, 2);
    push(&mut flow, 1).expect("one step behind");
    push(&mut flow, 2).expect("two steps behind");
    let before = flow.clone();
    let waits = push(&mut flow, 3);
    assert_eq!(waits, refused(Action::Create, Reason::LineIsFull));
    assert!(waits.is_err_and(|error| error.waits_for_the_store()));
    assert_eq!(flow, before);
    // What a component reads is not a step for the store, so it goes on.
    take(&mut flow, BIG_ORDERS).expect("a record");
    assert_eq!(
        process(&mut flow, BIG_ORDERS),
        refused(Action::Process, Reason::LineIsFull)
    );
    flow.store().expect("the store takes a step");
    push(&mut flow, 3).expect("there is room for one step");
}

#[test]
fn l2_at_zero_every_step_is_stored_as_it_happens() {
    let mut flow = chain(2, 0);
    push(&mut flow, 1).expect("a push");
    assert_eq!(flow.log().line().len(), 0);
    assert_eq!(stored_buffer(&flow, ORDERS), [1]);
    step(&mut flow, BIG_ORDERS);
    assert_eq!(stored_state(&flow, BIG_ORDERS).steps, 1);
}

// ---- L3, A15: the two edges

#[test]
fn l3_a_source_answers_accepted_only_for_a_change_that_the_store_has() {
    let mut flow = chain(2, 4);
    push(&mut flow, 1).expect("a push");
    push(&mut flow, 2).expect("a push");
    let not_yet = refused(Action::Accept, Reason::NothingToAccept);
    assert_eq!(flow.accept(ORDERS), not_yet);
    flow.store().expect("the first push is stored");
    assert_eq!(flow.accept(ORDERS), Ok(()));
    assert_eq!(flow.accept(ORDERS), not_yet);
    assert_eq!(flow.log().accepted(ORDERS), Some(1));
    assert_eq!(
        flow.accept(EMAIL),
        refused(Action::Accept, Reason::IsNotASource)
    );
}

#[test]
fn l3_a_reaction_is_given_a_record_only_when_the_store_has_it() {
    let mut flow = chain(2, 4);
    push(&mut flow, 1).expect("a push");
    // `big-orders` is no reaction, and does not wait.
    step(&mut flow, BIG_ORDERS);
    flow.store().expect("the push is stored");
    assert_eq!(flow.next_to_take(EMAIL), None);
    assert_eq!(
        take(&mut flow, EMAIL),
        refused(Action::Take, Reason::RecordNotStored)
    );
    flow.store().expect("the step of `big-orders` is stored");
    assert_eq!(flow.next_to_take(EMAIL), Some(from(BIG_ORDERS, EMAIL)));
    step(&mut flow, EMAIL);
}

#[test]
fn a15_a_reaction_takes_its_position_only_when_the_store_has_every_step_of_the_sender() {
    for start in [Start::FromInputs, Start::Empty, Start::FromProvider] {
        let reaction = ComponentDefinition {
            start,
            ..definition(&[])
        };
        let email = ComponentId(1);
        let graph = Graph::new(vec![definition(&[2]), reaction], [from(ORDERS, email)]);
        let logging = Logging {
            ahead: 4,
            reactions: BTreeSet::from([email]),
        };
        let mut flow: LoggedFlow =
            Flow::logged(graph.expect("a graph"), logging, MemoryStore::default())
                .expect("a logged graph");
        push(&mut flow, 1).expect("a push");
        let takes = |flow: &mut LoggedFlow| match start {
            Start::FromInputs => (Action::OpenStreams, flow.open_streams(email)),
            Start::Empty => (Action::Begin, flow.begin(email)),
            Start::FromProvider => (Action::FinishLoad, flow.finish_load(email)),
        };
        if start == Start::FromProvider {
            // It has no position while it loads, so it can begin to.
            flow.open_streams(email).expect("the load begins");
        }
        let (action, answer) = takes(&mut flow);
        assert_eq!(answer, refused(action, Reason::SenderNotStored));
        store_all(&mut flow);
        assert_eq!(takes(&mut flow).1, Ok(()));
        assert_eq!(place(&flow, from(ORDERS, email)), Place::Placed);
    }
}

// ---- A14: what goes onto the line

#[test]
fn a14_every_other_change_goes_through_the_line_of_writes() {
    let port = from(ORDERS, BIG_ORDERS).from;
    let mut flow = chain(2, 9);
    push(&mut flow, 1).expect("a push");
    push(&mut flow, 2).expect("a push");
    store_all(&mut flow);
    let mut on_the_line = |change: &dyn Fn(&mut LoggedFlow) -> Result<(), FlowError>| {
        change(&mut flow).expect("a change");
        assert_eq!(flow.log().line().len(), 1);
        store_all(&mut flow);
        stored(&flow).clone()
    };
    let resized = on_the_line(&|flow| flow.resize(port, records(1)));
    assert_eq!(resized.buffers[&port].size, 1);
    assert!(resized.readings[&from(ORDERS, BIG_ORDERS)].in_error);
    let started = on_the_line(&|flow| flow.start_again(BIG_ORDERS));
    assert!(!started.readings[&from(ORDERS, BIG_ORDERS)].in_error);
    let restarted = on_the_line(&|flow| flow.restart(BIG_ORDERS));
    assert_eq!(restarted.components[&BIG_ORDERS].epoch, 1);
    let stopped = on_the_line(&|flow| flow.command(ORDERS, Command::Stop));
    assert_eq!(stopped.components[&ORDERS].switch, Switch::Off);
}

#[test]
fn a14_what_a_component_has_read_its_waiting_and_its_failure_are_not_stored() {
    let mut flow = chain(2, 9);
    push(&mut flow, 1).expect("a push");
    store_all(&mut flow);
    take(&mut flow, BIG_ORDERS).expect("a record");
    flow.failure(BIG_ORDERS).expect("a failure");
    flow.hold(EMAIL).expect("`email` waits for `big-orders`");
    assert_eq!(flow.log().line().len(), 0);
    flow.crash().expect("a crash");
    let [_, big_orders, email] = &flow.world().components[..] else {
        panic!("three components");
    };
    assert!(!big_orders.failed && big_orders.inside.is_empty() && !email.held);
    assert_eq!((big_orders.since, email.since), (None, None));
    // The record that was only read is there to be processed.
    step(&mut flow, BIG_ORDERS);
}

/// C5: a record that comes back from the store has been there for no tick, and the
/// join begins to work then. So the record waits a whole window again.
#[test]
fn a14_c5_the_age_of_a_record_and_the_count_of_the_join_are_not_stored() {
    let joined = ComponentDefinition {
        window: 5,
        ..definition(&[])
    };
    let connections = [from(ORDERS, EMAIL), from(BIG_ORDERS, EMAIL)];
    let components = vec![definition(&[4]), definition(&[4]), joined];
    let graph = Graph::new(components, connections).expect("a graph");
    let logging = Logging {
        ahead: 9,
        ..Logging::default()
    };
    let mut flow = Flow::logged(graph, logging, MemoryStore::default()).expect("a logged graph");
    store_all(&mut flow);
    load(&mut flow, EMAIL).expect("the load");
    push(&mut flow, 1).expect("a push");
    store_all(&mut flow);
    let had = stored(&flow).clone();
    assert_eq!(flow.tick_by(3), Ok(3));
    assert_eq!(flow.world().age(0, 1), 3);
    assert_eq!(flow.world().components[EMAIL.0].worked, 3);
    // A tick is no step on the line, and nothing of it reaches the store with the next one.
    assert_eq!(flow.log().line().len(), 0);
    push(&mut flow, 2).expect("a push");
    store_all(&mut flow);
    let buffers = |stored: &Stored<u64>| stored.buffers.values().next().cloned();
    let (had, has) = (buffers(&had), buffers(stored(&flow)));
    let record = |of: &Option<Buffer<u64>>| of.as_ref().map(|buffer| buffer.records[0].clone());
    assert_eq!(record(&had), record(&has));

    flow.crash().expect("a crash");
    store_all(&mut flow);
    assert_eq!([1, 2].map(|number| flow.world().age(0, number)), [0, 0]);
    assert_eq!(flow.world().components[EMAIL.0].worked, 0);
    assert_eq!(flow.tick_by(9), Ok(5));
    assert_eq!(flow.next_to_take(EMAIL), Some(connections[0]));
}

// ---- L4, A16: a crash

#[test]
fn l4_after_a_crash_the_graph_is_as_the_store_has_it() {
    let mut flow = chain(4, 4);
    push(&mut flow, 1).expect("a push");
    step(&mut flow, BIG_ORDERS);
    flow.store().expect("the push is stored");
    let stored_then = flow.log().store().stored().clone();
    push(&mut flow, 2).expect("a push");
    flow.crash().expect("a crash");
    assert_eq!(flow.log().line().len(), 0);
    // The step of `big-orders` is gone whole: its state, its position and what it sent.
    let [orders, big_orders, _] = &flow.world().components[..] else {
        panic!("three components");
    };
    assert_eq!((orders.made, big_orders.steps), (1, 0));
    assert_eq!(flow.world().readings[0].done, 0);
    assert_eq!(flow.world().buffers[0].records.len(), 1);
    assert!(flow.world().buffers[1].records.is_empty());
    assert_eq!(stored(&flow).components, stored_then.components);
    assert_eq!(stored(&flow).buffers, stored_then.buffers);
}

/// The time that a component has passed and its count of late records are
/// stored, so a record that was late before the crash is late after it.
#[test]
fn l4_c5_a_late_record_is_late_after_a_crash_too() {
    let mut flow = chain(4, 4);
    for (change, source_time) in [(1, 5), (2, 3), (3, 4)] {
        let outputs = sent(&flow, ORDERS, change);
        flow.create(ORDERS, source_time, outputs).expect("a push");
    }
    step(&mut flow, BIG_ORDERS);
    store_all(&mut flow);
    step(&mut flow, BIG_ORDERS);
    store_all(&mut flow);
    let had = stored_state(&flow, BIG_ORDERS);
    assert_eq!((had.passed, had.lates), (5, 1));
    flow.crash().expect("a crash");
    let big_orders = &flow.world().components[1];
    assert_eq!((big_orders.passed, big_orders.lates), (5, 1));
    take(&mut flow, BIG_ORDERS).expect("a record");
    assert!(flow.next_record(BIG_ORDERS).expect("a record").late);
    process(&mut flow, BIG_ORDERS).expect("one step");
    assert_eq!(flow.world().components[1].lates, 2);
}

#[test]
fn a16_a_record_that_is_made_again_has_the_id_of_the_lost_one() {
    let mut flow = chain(4, 4);
    push(&mut flow, 1).expect("a push");
    flow.store().expect("the push is stored");
    step(&mut flow, BIG_ORDERS);
    push(&mut flow, 2).expect("a push");
    let ids = |flow: &LoggedFlow| -> Vec<(u64, u64, u64, u64)> {
        let buffers = flow.world().buffers.iter();
        let all = buffers.flat_map(|buffer| &buffer.records);
        all.map(|r| (r.epoch, r.number, r.step, r.payload))
            .collect()
    };
    let lost = ids(&flow);
    // It was given to no reaction.
    assert_eq!(flow.next_to_take(EMAIL), None);
    flow.crash().expect("a crash");
    // The store has the first change of `orders`, so the outside pushes only the second one again.
    assert_eq!(flow.world().components[0].made, 1);
    step(&mut flow, BIG_ORDERS);
    push(&mut flow, 2).expect("a push");
    assert_eq!(ids(&flow), lost);
    assert!(flow.world().components.iter().all(|c| c.epoch == 0));
}

#[test]
fn a16_a_component_that_had_not_finished_its_load_begins_it_again() {
    let mut flow = chain_with(2, 4, MemoryStore::default());
    flow.open_streams(BIG_ORDERS).expect("the streams open");
    push(&mut flow, 1).expect("a push");
    store_all(&mut flow);
    assert_eq!(stored_state(&flow, BIG_ORDERS).phase, Phase::Loading);
    flow.crash().expect("a crash");
    assert_eq!(flow.world().components[1].phase, Phase::New);
    assert_eq!(place(&flow, from(ORDERS, BIG_ORDERS)), Place::None);
    // Nothing is kept for it.
    assert!(flow.world().buffers[0].records.is_empty());
    load(&mut flow, BIG_ORDERS).expect("the load begins again");
}

/// One call of the script below.
type Call = fn(&mut LoggedFlow) -> Result<(), FlowError>;

/// Every kind of step that goes to the store, and some that do not. `email`
/// takes only what is stored, and so the script has a store step wherever that matters.
const SCRIPT: &[Call] = &[
    |f| f.open_streams(BIG_ORDERS),
    |f| push(f, 1),
    |f| f.finish_load(BIG_ORDERS),
    |f| take(f, BIG_ORDERS),
    store_if_behind,
    store_if_behind,
    |f| f.open_streams(EMAIL),
    |f| f.finish_load(EMAIL),
    |f| process(f, BIG_ORDERS),
    |f| push(f, 2),
    store_if_behind,
    store_if_behind,
    |f| take(f, EMAIL),
    |f| process(f, EMAIL),
    |f| f.failure(BIG_ORDERS),
    |f| f.hold(EMAIL),
    |f| push(f, 3),
    |f| f.recover(BIG_ORDERS),
    store_if_behind,
    |f| f.resize(from(ORDERS, BIG_ORDERS).from, records(1)),
    |f| f.start_again(BIG_ORDERS),
    store_if_behind,
    |f| f.restart(BIG_ORDERS),
    |f| f.open_streams(BIG_ORDERS),
    store_if_behind,
    |f| f.finish_load(BIG_ORDERS),
    |f| push(f, 4),
    |f| f.command(BIG_ORDERS, Command::Drain),
    store_if_behind,
    store_if_behind,
    |f| take(f, BIG_ORDERS),
    |f| process(f, BIG_ORDERS),
    |f| f.finish_drain(BIG_ORDERS),
    |f| f.command(BIG_ORDERS, Command::Start),
];

fn store_if_behind(flow: &mut LoggedFlow) -> Result<(), FlowError> {
    if flow.log().line().len() == 0 {
        return Ok(());
    }
    flow.store()
}

/// The script up to the call whose write the store did not take. True: it got to its end, and all is stored.
fn play(flow: &mut LoggedFlow) -> bool {
    let calls = SCRIPT.iter().copied();
    for (at, call) in calls.chain([store_if_behind as Call; 9]).enumerate() {
        loop {
            match call(flow) {
                Ok(()) => break,
                // A call that waits for the store is made again after each of its steps.
                Err(error) if error.waits_for_the_store() => match flow.store() {
                    Ok(()) => {}
                    Err(FlowError::StoreFailed) => return false,
                    Err(other) => panic!("call {at}: {error}, and then {other}"),
                },
                Err(FlowError::StoreFailed) => return false,
                Err(error) => panic!("call {at}: {error}"),
            }
        }
    }
    true
}

/// A graph that got only what the first writes had: the script on a store that
/// is never behind, up to the step whose write was the last one.
fn fed_with(writes: u64) -> World<u64> {
    let mut flow = chain_with(3, 0, MemoryStore::default());
    for call in SCRIPT {
        if flow.log().store().writes() == writes {
            break;
        }
        call(&mut flow).expect("the script");
    }
    assert_eq!(flow.log().store().writes(), writes);
    flow.crash().expect("the process ends there");
    flow.world().clone()
}

/// The script runs once for each of its writes, and the process ends at that write.
#[test]
fn l4_a16_a_crash_at_every_write_leaves_what_the_store_had() {
    for ahead in 0..=3 {
        let mut whole = chain_with(3, ahead, MemoryStore::default());
        assert!(play(&mut whole));
        let writes = whole.log().store().writes();
        assert!(writes > 15, "the script has {writes} writes");
        // The first write is the graph at first, before the script.
        for at in 2..=writes {
            let mut flow = chain_with(3, ahead, MemoryStore::that_fails_at(at));
            assert!(!play(&mut flow), "no write {at}");
            assert_eq!(flow.store(), Err(FlowError::StoreFailed));
            flow.crash().expect("a crash");
            let mut world = flow.world().clone();
            let had = fed_with(at - 1);
            // The Graph Time is not turned back, and nothing else is ahead of the store.
            assert!(world.now >= had.now);
            world.now = had.now;
            assert_eq!(world, had, "{ahead} steps ahead, a crash at write {at}");
            goes_on(&mut flow);
        }
    }
}

/// After the crash `orders` pushes again what the store did not have, and more,
/// and each of these changes arrives at `email` once.
fn goes_on(flow: &mut LoggedFlow) {
    let states = |flow: &LoggedFlow| flow.world().components.clone();
    if states(flow)[1].switch != Switch::On {
        let _ = flow.command(BIG_ORDERS, Command::Start);
        store_all(flow);
    }
    for c in [BIG_ORDERS, EMAIL] {
        if flow.start_again(c).is_ok() {
            store_all(flow);
        }
        if flow.restart(c).is_ok() {
            store_all(flow);
        }
        if states(flow)[c.0].phase == Phase::New {
            load(flow, c).expect("the load");
            store_all(flow);
        }
    }
    let mut arrived = Vec::new();
    let made = states(flow)[0].made;
    // First what was stored and not finished, so that no reader loses its place.
    for change in made..=6 {
        if change > made {
            push(flow, change).expect("a push");
            store_all(flow);
        }
        while flow.next_to_take(BIG_ORDERS).is_some() {
            step(flow, BIG_ORDERS);
            store_all(flow);
        }
        while let Some(k) = flow.next_to_take(EMAIL) {
            flow.take(k).expect("a record");
            arrived.push(flow.next_record(EMAIL).expect("a record").record.payload);
            process(flow, EMAIL).expect("one step");
            store_all(flow);
        }
    }
    let expected: Vec<u64> = (made + 1..=6).collect();
    assert!(
        arrived.ends_with(&expected) && arrived.windows(2).all(|w| w[0] < w[1]),
        "{arrived:?} arrived, and {made} changes were stored at the crash"
    );
}

// ---- L6: a push and a reduce that would drop what the store does not have

#[test]
fn l6_a_push_that_would_drop_an_unstored_record_waits_for_the_store() {
    let mut flow = chain(1, 4);
    push(&mut flow, 1).expect("a push");
    assert_eq!(flow.push_waits(ORDERS, &[0]), Ok(true));
    let before = flow.clone();
    assert_eq!(
        push(&mut flow, 2),
        refused(Action::Create, Reason::WouldDropUnstored)
    );
    assert_eq!(flow, before);
    // A step that sends nothing drops nothing.
    assert_eq!(flow.push_waits(ORDERS, &[]), Ok(false));
    flow.store().expect("the first push is stored");
    // S3: it never waits for the reader, which loses its place for a record that the store has.
    assert_eq!(flow.push_waits(ORDERS, &[0]), Ok(false));
    push(&mut flow, 2).expect("a push");
    assert_eq!(place(&flow, from(ORDERS, BIG_ORDERS)), Place::Lost);
}

/// The same for a component in the middle of the graph.
#[test]
fn l6_a_step_that_would_drop_an_unstored_record_waits_for_the_store() {
    let logging = Logging {
        ahead: 9,
        reactions: BTreeSet::from([EMAIL]),
    };
    let graph = chain_graph(definition(&[2]), definition(&[1]));
    let mut flow: LoggedFlow =
        Flow::logged(graph, logging, MemoryStore::default()).expect("a logged graph");
    for c in [BIG_ORDERS, EMAIL] {
        load(&mut flow, c).expect("the load");
        store_all(&mut flow);
    }
    push(&mut flow, 1).expect("a push");
    push(&mut flow, 2).expect("a push");
    step(&mut flow, BIG_ORDERS);
    assert_eq!(flow.push_waits(BIG_ORDERS, &[0]), Ok(true));
    take(&mut flow, BIG_ORDERS).expect("a record");
    let before = flow.clone();
    assert_eq!(
        process(&mut flow, BIG_ORDERS),
        refused(Action::Process, Reason::WouldDropUnstored)
    );
    assert_eq!(flow, before);
    // The two pushes are stored, and then the step whose record would be dropped.
    for _ in 0..2 {
        flow.store().expect("a push is stored");
        assert_eq!(flow.push_waits(BIG_ORDERS, &[0]), Ok(true));
    }
    flow.store().expect("the step is stored");
    process(&mut flow, BIG_ORDERS).expect("one step");
    assert_eq!(place(&flow, from(BIG_ORDERS, EMAIL)), Place::Lost);
}

/// `big-orders` took these steps, which the store has, and restarted
/// completely, which the store has not. `email` has not started yet.
fn restarted_after(steps: u64, reactions: BTreeSet<ComponentId>) -> LoggedFlow {
    let logging = Logging {
        ahead: 9,
        reactions,
    };
    let graph = chain_graph(definition(&[1]), definition(&[1]));
    let mut flow = Flow::logged(graph, logging, MemoryStore::default()).expect("a logged graph");
    load(&mut flow, BIG_ORDERS).expect("the load");
    for change in 1..=steps {
        push(&mut flow, change).expect("a push");
        step(&mut flow, BIG_ORDERS);
    }
    for change in 1..=2 {
        store_all(&mut flow);
        push(&mut flow, steps + change).expect("a push");
    }
    flow.start_again(BIG_ORDERS)
        .expect("a person starts it, because it has lost its place");
    store_all(&mut flow);
    flow.restart(BIG_ORDERS).expect("a complete restart");
    load(&mut flow, BIG_ORDERS).expect("the load");
    flow
}

/// The store has a record with the same number, but it is one of the old epoch.
#[test]
fn l6_a6_a_record_of_an_epoch_that_is_not_stored_is_not_dropped() {
    let mut flow = restarted_after(2, BTreeSet::new());
    load(&mut flow, EMAIL).expect("the load");
    push(&mut flow, 5).expect("a push");
    step(&mut flow, BIG_ORDERS);
    let record = &flow.world().buffers[1].records[0];
    assert_eq!((record.epoch, record.number), (1, 1));
    let old = stored_state(&flow, BIG_ORDERS);
    assert_eq!((old.epoch, old.steps), (0, 2));
    assert_eq!(flow.push_waits(BIG_ORDERS, &[0]), Ok(true));
    store_all(&mut flow);
    assert_eq!(flow.push_waits(BIG_ORDERS, &[0]), Ok(false));
}

/// The sender has taken as many steps as the store has, but the store has those of the old epoch.
#[test]
fn a15_a6_a_reaction_waits_until_the_store_has_the_epoch_of_the_sender() {
    let mut flow = restarted_after(1, BTreeSet::from([EMAIL]));
    push(&mut flow, 4).expect("a push");
    step(&mut flow, BIG_ORDERS);
    let (old, new) = (stored_state(&flow, BIG_ORDERS), &flow.world().components[1]);
    assert_eq!((old.epoch, new.epoch), (0, 1));
    assert_eq!((old.steps, old.phase), (new.steps, new.phase));
    let waits = refused(Action::OpenStreams, Reason::SenderNotStored);
    assert_eq!(flow.open_streams(EMAIL), waits);
    store_all(&mut flow);
    assert_eq!(flow.open_streams(EMAIL), Ok(()));
}

#[test]
fn l6_s8_a_reduce_that_would_drop_an_unstored_record_waits_for_the_store() {
    let port = from(ORDERS, BIG_ORDERS).from;
    let mut flow = chain(3, 4);
    for change in 1..=3 {
        push(&mut flow, change).expect("a push");
    }
    // To two records it drops the first one, and to one record also the second one.
    flow.store().expect("the first push is stored");
    let waits = refused(Action::Resize, Reason::WouldDropUnstored);
    assert_eq!(flow.resize(port, records(1)), waits);
    assert_eq!(flow.clone().resize(port, records(2)), Ok(()));
    flow.store().expect("the second push is stored");
    assert_eq!(flow.resize(port, records(1)), Ok(()));
}

#[test]
fn l6_s9_a_component_that_grows_its_buffer_drops_nothing_and_does_not_wait() {
    let orders = ComponentDefinition {
        grows_before_push: true,
        ..definition(&[1])
    };
    let logging = Logging {
        ahead: 4,
        reactions: BTreeSet::new(),
    };
    let graph = chain_graph(orders, definition(&[1]));
    let mut flow: LoggedFlow =
        Flow::logged(graph, logging, MemoryStore::default()).expect("a logged graph");
    load(&mut flow, BIG_ORDERS).expect("the load");
    push(&mut flow, 1).expect("a push");
    push(&mut flow, 2).expect("a push at a full buffer");
    store_all(&mut flow);
    assert_eq!(stored_buffer(&flow, ORDERS), [1, 2]);
}

// ---- The two graphs, and the store

/// Calls that every graph allows: what a component does.
fn the_same_script<L: Kept<u64>>(flow: &mut Flow<u64, L>) {
    load(flow, BIG_ORDERS).expect("the load");
    load(flow, EMAIL).expect("the load");
    for change in 1..=2 {
        push(flow, change).expect("a push");
    }
    step(flow, BIG_ORDERS);
    step(flow, EMAIL);
    flow.failure(BIG_ORDERS).expect("a failure");
    push(flow, 3).expect("a push");
    flow.hold(EMAIL).expect("`email` waits");
    flow.recover(BIG_ORDERS).expect("it comes back");
    step(flow, BIG_ORDERS);
    push(flow, 4).expect("a push");
    push(flow, 5).expect("a push that takes the place of `big-orders`");
    flow.start_again(BIG_ORDERS).expect("a start");
    flow.restart(BIG_ORDERS).expect("a complete restart");
}

#[test]
fn a_component_works_in_both_graphs_without_knowing_which_it_is_in() {
    let mut logged = chain_with(2, 0, MemoryStore::default());
    let mut memory = Flow::new(chain_graph(definition(&[2]), definition(&[2])));
    the_same_script(&mut logged);
    the_same_script(&mut memory);
    assert_eq!(logged.world(), memory.world());
}

#[test]
fn a_store_that_fails_ends_the_flow_until_a_crash() {
    // The first write is the graph at first, the next two are the loads, and the fourth is a push.
    for ahead in [0, 2] {
        let mut flow = chain_with(2, ahead, MemoryStore::that_fails_at(4));
        for c in [BIG_ORDERS, EMAIL] {
            load(&mut flow, c).expect("the load");
            store_all(&mut flow);
        }
        let push_and_store = |flow: &mut LoggedFlow| match push(flow, 1) {
            Ok(()) if ahead > 0 => flow.store(),
            answer => answer,
        };
        let failed = Err(FlowError::StoreFailed);
        assert_eq!(push_and_store(&mut flow), failed);
        assert!(flow.log().has_failed());
        assert_eq!(flow.store(), failed);
        assert_eq!(flow.failure(EMAIL), failed);
        assert_eq!(
            flow.tick(),
            refused(Action::Tick, Reason::TimeChangesNothing)
        );
        flow.crash().expect("the process starts again");
        assert_eq!(flow.world().components[0].made, 0);
        assert_eq!(push_and_store(&mut flow), Ok(()));
        assert_eq!(stored_buffer(&flow, ORDERS), [1]);
    }
}

#[test]
fn a_logged_graph_begins_with_what_the_store_has_and_with_reactions_of_the_graph() {
    let mut old = chain(1, 0);
    let used = old.log().store().clone();
    let graph = || chain_graph(definition(&[1]), definition(&[1]));
    let new = Flow::logged(graph(), Logging::default(), used).expect("the store has a graph");
    old.crash().expect("the process ends");
    assert_eq!(new.world(), old.world());
    let logging = Logging {
        ahead: 0,
        reactions: BTreeSet::from([ComponentId(7)]),
    };
    assert_eq!(
        Flow::logged(graph(), logging, MemoryStore::<u64>::default()),
        Err(FlowError::UnknownComponent(ComponentId(7)))
    );
}

/// L4: the process can end again while it starts. Then it only starts once more.
#[test]
fn l4_a_crash_while_the_graph_comes_back_from_the_store_loses_nothing_more() {
    // The first write is the graph at first, the next two are the two calls below that go to the store.
    let store = MemoryStore::that_fails_at(4);
    let mut flow = chain_with(2, 0, store);
    load(&mut flow, BIG_ORDERS).expect("the load");
    push(&mut flow, 1).expect("a push");
    let had = stored(&flow).clone();
    assert_eq!(flow.crash(), Err(FlowError::StoreFailed));
    assert_eq!(push(&mut flow, 2), Err(FlowError::StoreFailed));
    assert_eq!(stored(&flow), &had);
    flow.crash().expect("the next start");
    step(&mut flow, BIG_ORDERS);
}
