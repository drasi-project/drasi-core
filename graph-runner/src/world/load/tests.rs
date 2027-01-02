// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_contracts::{
    contract::{prelude::Node, ComponentId, GraphTime, Ports},
    Role,
};
use drasi_core_types::interface::GraphLogStore;
use drasi_graph_flow::Lifecycle;
use drasi_scripted_components::{ScriptedStateStore, Scripts};
use tokio::sync::mpsc::unbounded_channel;

use super::*;
use crate::{
    beginning::read, world::Next, world::Origin, world::Owner, ComponentPlan, Input, LogOptions,
    StartedBy, WholeGraph,
};

fn id(name: &str) -> ComponentId {
    ComponentId::predictable([("test", name)])
}

fn runs(world: &mut World, name: &str) -> Place {
    let at = world.place(&id(name)).expect("a component");
    let role = world.node(at).expect("a component").role;
    let object = world.built(at, role, false, None).expect("built");
    world.runs(at, object, StartedBy::Person).expect("it runs");
    at
}

fn load_of(world: &mut World, at: Place) -> Load {
    match world.next(at) {
        Ok(Next::Load(load)) => load,
        _ => panic!("no load"),
    }
}

/// The answer for a load comes when its component has given it up and begun another
/// one. On several threads the work can be between its two looks at the world then.
#[test]
fn a8_b4_a_load_that_was_given_up_writes_nothing_into_the_next_one() {
    let (events, _controller) = unbounded_channel();
    let mut world = World::new(events, None, GraphTime::default()).expect("a world");
    let mut ports = Ports::default();
    ports.output("out");
    let orders = ComponentPlan::new(id("orders"), "orders", Role::Source, ports);
    world.add(orders, None).expect("a source");
    let mut ports = Ports::default();
    ports.input("in");
    let mut email = ComponentPlan::new(id("email"), "email", Role::Reaction, ports);
    email.start = Start::FromInputs;
    world.add(email, None).expect("a reaction");
    let input = Input {
        reader: id("email"),
        in_port: "in".to_owned(),
        sender: id("orders"),
        out_port: "out".to_owned(),
    };
    world.connect(&input, None).expect("a connection");

    let orders = runs(&mut world, "orders");
    let email = runs(&mut world, "email");
    let first = load_of(&mut world, email);
    world
        .asked_to_leave(email, Lifecycle::Stopping { abort: true })
        .expect("a stop");
    world.node_mut(email).expect("`email`").work = None;
    world.rests(email).expect("at rest");
    runs(&mut world, "email");
    let second = load_of(&mut world, email);
    assert_ne!(first.number, second.number);

    let part = &first.parts[0];
    let late = world.data_stands_at((email, first.number), part, 7);
    late.expect("nothing to do");
    let log = |world: &World| world.node(orders).expect("`orders`").logs[0];
    let log_of_none = log(&world);
    assert_eq!(
        (log_of_none.data_at, log_of_none.has_positions),
        (None, None)
    );
    assert!(world.node(email).expect("`email`").has_up_to.is_empty());

    let part = &second.parts[0];
    let now = world.data_stands_at((email, second.number), part, 3);
    now.expect("its own load");
    assert_eq!(log(&world).data_at, Some(3));
    let has = &world.node(email).expect("`email`").has_up_to;
    assert_eq!(has.get(&part.connection), Some(&3));
}

/// The answer of the store for all that is on the line.
fn all_is_stored(world: &mut World) {
    while let Some(next) = world.next_write() {
        world.stored([(next.write.number, None)]);
    }
    assert_eq!(world.on_the_line(), 0);
}

/// B4: the state is the one of the moment at which the reader takes its place in the buffer, with
/// the steps that the store does not have. The question is asked here as the load of a
/// continuous model asks it, so that the state is read at two moments.
#[tokio::test]
async fn b4_l2_a_reader_that_starts_gets_the_state_of_the_moment_of_its_place() {
    let store = ScriptedStateStore::new(&Scripts::new().script("disk"));
    let options = LogOptions {
        log: store.open_log("shop").await.expect("a log"),
        steps_behind: 100,
    };
    let (events, _controller) = unbounded_channel();
    let found = read(&*options.log, []).await.expect("an empty log");
    let planned = World::planned(events, &options, WholeGraph::default(), &found.graph);
    let mut world = planned.expect("an empty graph");
    let begun = world.begins_from(found, 100, GraphTime::default(), None);
    begun.expect("a logged world");
    all_is_stored(&mut world);
    let mut ports = Ports::default();
    ports.output("out");
    world
        .add(
            ComponentPlan::new(id("orders"), "orders", Role::Source, ports),
            None,
        )
        .expect("a source");
    all_is_stored(&mut world);
    let mut ports = Ports::default();
    ports.input("in");
    let mut email = ComponentPlan::new(id("email"), "email", Role::Reaction, ports);
    email.start = Start::Empty;
    world.add(email, None).expect("a reaction");
    all_is_stored(&mut world);
    let input = Input {
        reader: id("email"),
        in_port: "in".to_owned(),
        sender: id("orders"),
        out_port: "out".to_owned(),
    };
    world.connect(&input, None).expect("a connection");
    all_is_stored(&mut world);
    let orders = runs(&mut world, "orders");
    all_is_stored(&mut world);
    let run = world.begin_run(orders).expect("a run");
    let owner = Owner::Work(world.node(orders).expect("`orders`").work.expect("work"));
    let push = |world: &mut World, count: u8| {
        let mut writes = StepWrites::default();
        let order = Change::insert(Node::new("Order", "1"));
        writes.records.push(("out".to_owned(), vec![order]));
        let count = Some(vec![count]);
        writes.state.insert((String::new(), "count".into()), count);
        world.push(orders, owner, Some(run), writes, &Origin::default())
    };
    push(&mut world, 1).expect("a push");
    let connection = world.connection(&input).expect("a connection");
    let place = world.sent_to(connection.from);
    let asked = world.ask_for(connection).expect("asked");
    assert!(asked.is_some());
    push(&mut world, 2).expect("a push");

    let asks = world.asks_of(orders).expect("asks");
    let [Ask {
        what: Asked::State { state, .. },
        ..
    }] = &asks[..]
    else {
        panic!("not one ask");
    };
    // The store has neither push.
    assert_eq!(world.on_the_line(), 2);
    assert_eq!((place, world.sent_to(connection.from)), (1, 2));
    let count = |state: Arc<dyn StateRead>| async move { state.read("", "count").await };
    let at_its_place = count(state.clone()).await.expect("a read");
    assert_eq!(at_its_place, Some(vec![1]));
    let now = world.state(orders).expect("the state");
    assert_eq!(count(now).await.expect("a read"), Some(vec![2]));
}
