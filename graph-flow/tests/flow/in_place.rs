// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component that gets another definition in its place, while its readers
//! can run. No model has it. So here it is compared with what the graph could do
//! before: remove the component, add it with the other definition, and connect
//! everything again. The random scripts of `random_states.rs` make the same
//! comparison, and check every property after such a change.

use drasi_graph_flow::{
    Change, Command, ComponentDefinition, ComponentId, Connection, Due, Graph, GraphError, Joint,
    Lifecycle, Object, Phase, Place, PortId, Report, Start, World,
};

use crate::states::{definition, from, Host};

const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const EMAIL: ComponentId = ComponentId(2);
const AUDIT: ComponentId = ComponentId(3);
const RETURNS: ComponentId = ComponentId(4);

type GraphFlow<P> = drasi_graph_flow::GraphFlow<P>;

/// All that a flow is, but the epoch of the component that changed: now, and when each
/// component without an object has its next one.
type Same<P> = (Graph, [(World<P>, Vec<Joint>); 2]);

fn same<P: Clone>(mut flow: GraphFlow<P>, c: ComponentId) -> Same<P> {
    let report = |flow: &mut GraphFlow<P>, c, object| {
        let lifecycle = Lifecycle::AtRest;
        let report = Report { lifecycle, object };
        assert_eq!(flow.changed(c, report), Ok(Due::Nothing));
    };
    report(&mut flow, c, None);
    let graph = flow.flow().graph().clone();
    let all: Vec<ComponentId> = graph.components().map(|(c, _)| c).collect();
    let joint = |flow: &GraphFlow<P>, c| *flow.joint(c).expect("a component");
    let looks = |flow: &GraphFlow<P>| {
        let mut world = flow.flow().world().clone();
        world.components[c.0].epoch = 0;
        for reading in &mut world.readings {
            if reading.place == Place::None {
                // Where a place was that is gone. The next one begins at the end of the buffer.
                (reading.done, reading.read) = (0, 0);
            }
        }
        let joints: Vec<Joint> = all.iter().map(|c| joint(flow, *c)).collect();
        (world, joints)
    };
    let (mut now, joints) = looks(&flow);
    let gone = all.iter().copied();
    let gone = gone.filter(|c| joint(&flow, *c).object.is_none());
    let gone: Vec<ComponentId> = gone.collect();
    for reader in gone.iter().filter(|other| **other != c) {
        // Its last object left these, and its next one begins with its own: `next` shows it.
        // A connection that goes and comes can put them back before that.
        let state = &mut now.components[reader.0];
        (state.phase, state.held) = (Phase::New, false);
    }
    for (number, without) in (1_000_000..).zip(gone) {
        let keeps_data = false;
        report(&mut flow, without, Some(Object { number, keeps_data }));
    }
    let next = looks(&flow);
    (graph, [(now, joints), next])
}

/// The flow after the change in place.
pub(crate) fn after_the_change<P: Clone>(
    flow: &GraphFlow<P>,
    c: ComponentId,
    change: &Change,
) -> Same<P> {
    let mut flow = flow.clone();
    flow.change_component(c, change.clone()).expect("a change");
    same(flow, c)
}

/// The flow after the component was removed and added again, with the connections that the
/// change gives it. Its readers have no object.
pub(crate) fn removed_and_added<P: Clone>(
    flow: &GraphFlow<P>,
    c: ComponentId,
    change: &Change,
) -> Same<P> {
    let mut flow = flow.clone();
    let all: Vec<Connection> = flow.flow().graph().connections().collect();
    let read: Vec<Connection> = all.into_iter().filter(|k| k.from.component == c).collect();
    for connection in &read {
        flow.remove_connection(*connection).expect("no object");
    }
    flow.remove_component(c).expect("nothing reads it");
    let again = flow.add_component(change.definition.clone());
    assert_eq!(again, Ok(c), "it has its old place");
    for from in &change.inputs {
        let input = Connection {
            from: *from,
            reader: c,
        };
        flow.add_connection(input).expect("an input");
    }
    for mut connection in read {
        if let Some(port) = change.ports_that_stay.get(&connection.from.port) {
            connection.from.port = *port;
            flow.add_connection(connection)
                .expect("a reader without an object");
        }
    }
    same(flow, c)
}

fn port(component: ComponentId, port: usize) -> PortId {
    PortId { component, port }
}

fn reads(component: ComponentId, number: usize, reader: ComponentId) -> Connection {
    Connection {
        from: port(component, number),
        reader,
    }
}

/// `orders` feeds `big-orders`. `email` reads its port 0, and `audit` its port 1. Nobody reads
/// `returns`. `big-orders` has two records to process, and each of its readers one.
fn at_work() -> Host {
    let components = [&[4][..], &[4, 4], &[], &[], &[4]];
    let components = components.map(definition).to_vec();
    let connections = [
        from(ORDERS, BIG_ORDERS),
        reads(BIG_ORDERS, 0, EMAIL),
        reads(BIG_ORDERS, 1, AUDIT),
    ];
    let graph = Graph::new(components, connections).expect("a graph");
    let mut host = Host::new(GraphFlow::new(graph).expect("a graph with states"));
    for c in [ORDERS, BIG_ORDERS, EMAIL, AUDIT, RETURNS] {
        host.begins(c);
    }
    host.push(ORDERS, 1);
    host.finishes(BIG_ORDERS);
    host.push(ORDERS, 2);
    host.push(ORDERS, 3);
    host
}

/// `big-orders` stops where it is, and its object goes.
fn between_two_objects(host: &mut Host) {
    assert_eq!(host.goes(BIG_ORDERS, Lifecycle::AtRest), Due::Nothing);
    let gone = host.report(BIG_ORDERS, Lifecycle::AtRest, None);
    assert_eq!(gone, Due::Nothing);
}

fn loses_its_object(host: &mut Host, c: ComponentId) {
    assert_eq!(host.goes(c, Lifecycle::AtRest), Due::Nothing);
    assert_eq!(host.report(c, Lifecycle::AtRest, None), Due::Nothing);
}

/// It reads `returns` too, its two ports have other numbers, and there is a new one before
/// them. It has other sizes and another way to start.
fn change() -> Change {
    Change {
        definition: ComponentDefinition {
            start: Start::Empty,
            ..definition(&[1, 2, 3])
        },
        ports_that_stay: [(0, 2), (1, 1)].into(),
        inputs: vec![port(ORDERS, 0), port(RETURNS, 0)],
    }
}

/// The port that `email` reads goes.
fn without_the_port_of_email() -> Change {
    Change {
        definition: definition(&[2]),
        ports_that_stay: [(1, 0)].into(),
        inputs: vec![port(ORDERS, 0)],
    }
}

fn changes(host: &mut Host, change: Change) {
    let changed = host.flow.change_component(BIG_ORDERS, change);
    changed.expect("a change");
}

#[test]
fn g6_a_definition_changed_in_place_ends_where_a_removal_and_an_addition_end() {
    let a_source = Change {
        inputs: Vec::new(),
        ..change()
    };
    for change in [change(), without_the_port_of_email(), a_source] {
        let mut host = at_work();
        between_two_objects(&mut host);
        // C2: its place went with its object, and no sender keeps a record for it.
        assert!(host.buffered(ORDERS).is_empty());
        for reader in [EMAIL, AUDIT] {
            loses_its_object(&mut host, reader);
        }
        let changed = after_the_change(&host.flow, BIG_ORDERS, &change);
        let added = removed_and_added(&host.flow, BIG_ORDERS, &change);
        assert_eq!(changed, added);
    }
}

#[test]
fn b7_a_running_reader_of_a_port_that_stays_restarts_completely() {
    let mut host = at_work();
    let joints = |host: &Host| [EMAIL, AUDIT].map(|c| *host.flow.joint(c).expect("a component"));
    let objects = joints(&host).map(|joint| joint.object);
    between_two_objects(&mut host);
    changes(&mut host, change());
    // Each is at its port, which can have another number, with nothing of what waited for it.
    for (reader, number) in [(EMAIL, 2), (AUDIT, 1)] {
        assert_eq!(host.place(reads(BIG_ORDERS, number, reader)), Place::Lost);
        host.flow.restart(reader).expect("a complete restart");
        let waits = host.flow.open_streams(reader);
        assert!(waits.is_err(), "`big-orders` has no state yet");
    }
    let world = host.flow.flow().world();
    let buffers = host.flow.flow().graph().ports().zip(&world.buffers);
    for (p, buffer) in buffers.filter(|(p, _)| p.component == BIG_ORDERS) {
        assert!(buffer.records.is_empty());
        assert_eq!(buffer.size, p.port + 1);
    }
    // The new object takes its places, and the readers get what it sends.
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    host.flow.begin(BIG_ORDERS).expect("it starts empty");
    for reader in [EMAIL, AUDIT] {
        host.loads(reader);
    }
    host.push(RETURNS, 4);
    host.push(ORDERS, 5);
    assert_eq!(host.finishes(BIG_ORDERS), [4, 5]);
    for reader in [EMAIL, AUDIT] {
        assert_eq!(host.finishes(reader), [4, 5]);
    }
    assert_eq!(joints(&host).map(|joint| joint.object), objects);
    let runs = |joint: Joint| joint.lifecycle == Lifecycle::Running;
    assert_eq!(joints(&host).map(runs), [true; 2]);
}

/// P5, G5: one rule for the reader of a sender that leaves and of a port that goes.
#[test]
fn p5_a_reader_of_a_port_that_goes_is_as_after_its_sender_left() {
    let read = reads(BIG_ORDERS, 0, EMAIL);
    let change = without_the_port_of_email();
    let mut goes = at_work();
    between_two_objects(&mut goes);
    let mut leaves = goes.clone();
    // An object that has run keeps its connection in both.
    let kept = Err(GraphError::ReaderHasAnObject(read));
    let before = goes.clone();
    let answer = goes.flow.change_component(BIG_ORDERS, change.clone());
    assert_eq!(answer, kept);
    assert_eq!(goes, before);
    assert_eq!(leaves.flow.remove_connection(read), kept);

    for host in [&mut goes, &mut leaves] {
        loses_its_object(host, EMAIL);
    }
    changes(&mut goes, change);
    loses_its_object(&mut leaves, AUDIT);
    let gone = leaves.report(BIG_ORDERS, Lifecycle::NotInGraph, None);
    assert_eq!(gone, Due::Nothing);
    for connection in [read, reads(BIG_ORDERS, 1, AUDIT)] {
        let ends = leaves.flow.remove_connection(connection);
        ends.expect("a reader without an object");
    }
    let removed = leaves.flow.remove_component(BIG_ORDERS);
    removed.expect("nothing reads it");
    assert_eq!(goes.state(EMAIL), leaves.state(EMAIL));
    assert_eq!(goes.flow.joint(EMAIL), leaves.flow.joint(EMAIL));
    for host in [&goes, &leaves] {
        let mut inputs = host.flow.flow().graph().connections();
        assert!(inputs.all(|k| k.reader != EMAIL));
    }
}

#[test]
fn g3_c9_the_switch_stays_and_the_epoch_does_not_go_back() {
    for command in [None, Some(Command::Stop)] {
        let mut host = at_work();
        if let Some(command) = command {
            host.flow.command(BIG_ORDERS, command).expect("a command");
        }
        between_two_objects(&mut host);
        let before = *host.flow.joint(BIG_ORDERS).expect("a component");
        let epoch = host.state(BIG_ORDERS).epoch;
        let mut change = change();
        change.definition.switched_on = command.is_some();
        changes(&mut host, change);
        let after = *host.flow.joint(BIG_ORDERS).expect("a component");
        assert_eq!(after, before);
        assert_eq!(after.on, command.is_none());
        assert!(host.state(BIG_ORDERS).epoch >= epoch);
        host.build(BIG_ORDERS);
        assert!(host.state(BIG_ORDERS).epoch > epoch);
    }
}

fn refuses(host: &mut Host, c: ComponentId, change: Change, why: GraphError) {
    let before = host.clone();
    assert_eq!(host.flow.change_component(c, change), Err(why));
    assert_eq!(*host, before);
}

#[test]
fn k6_a_change_in_place_makes_no_cycle() {
    let mut host = at_work();
    let there = GraphError::HasAnObject(BIG_ORDERS);
    refuses(&mut host, BIG_ORDERS, change(), there);
    between_two_objects(&mut host);
    loses_its_object(&mut host, EMAIL);
    let of_email = Change {
        definition: definition(&[1]),
        ports_that_stay: [].into(),
        inputs: vec![port(BIG_ORDERS, 0)],
    };
    let changed = host.flow.change_component(EMAIL, of_email);
    changed.expect("`email` gets a port");
    let with = |inputs: &[PortId]| Change {
        inputs: inputs.to_vec(),
        ..change()
    };
    for back in [port(EMAIL, 0), port(BIG_ORDERS, 0)] {
        refuses(&mut host, BIG_ORDERS, with(&[back]), GraphError::Cycle);
    }
}

#[test]
fn a_change_in_place_is_refused_for_what_an_addition_and_a_connection_refuse() {
    let mut host = at_work();
    between_two_objects(&mut host);
    let with = |inputs: &[PortId]| Change {
        inputs: inputs.to_vec(),
        ..change()
    };
    let orders = port(ORDERS, 0);
    let twice = GraphError::Repeated(from(ORDERS, BIG_ORDERS));
    refuses(&mut host, BIG_ORDERS, with(&[orders, orders]), twice);
    let nothing = reads(ORDERS, 1, BIG_ORDERS);
    let no_port = GraphError::UnknownPort(nothing);
    refuses(&mut host, BIG_ORDERS, with(&[nothing.from]), no_port);
    let mut grows = change();
    grows.definition.grows_before_push = true;
    let why = GraphError::GrowsBeforePush(BIG_ORDERS);
    refuses(&mut host, BIG_ORDERS, grows, why);
    let nobody = ComponentId(9);
    let why = GraphError::UnknownComponent(nobody);
    refuses(&mut host, nobody, change(), why);
    // A port that was not there, one that is not there after it, and two for one.
    let wrong = [
        ([(0, 0), (2, 1)], 2),
        ([(0, 0), (1, 3)], 1),
        ([(0, 1), (1, 1)], 1),
    ];
    for (stay, wrong) in wrong {
        let change = Change {
            ports_that_stay: stay.into(),
            ..change()
        };
        let why = GraphError::PortCannotStay(port(BIG_ORDERS, wrong));
        refuses(&mut host, BIG_ORDERS, change, why);
    }
}
