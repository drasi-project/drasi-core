// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph whose components and connections come and go while data flows. In
//! the models the graph is fixed and a component can be not in it. So a graph
//! that is built step by step must reach the world of one that was whole at
//! first, and what no model can say is refused.

use drasi_graph_flow::{
    ComponentId, Connection, Due, Graph, GraphError, GraphFlow, Lifecycle, Place, PortId,
};

use crate::states::{definition, from, Host};

const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const EMAIL: ComponentId = ComponentId(2);
const AUDIT: ComponentId = ComponentId(3);

/// The four components, with `audit` as a second reader of `orders`.
fn connections() -> [Connection; 3] {
    [
        from(ORDERS, BIG_ORDERS),
        from(ORDERS, AUDIT),
        from(BIG_ORDERS, EMAIL),
    ]
}

fn definitions() -> [drasi_graph_flow::ComponentDefinition; 4] {
    [
        definition(&[2]),
        definition(&[2, 1]),
        definition(&[]),
        definition(&[]),
    ]
}

fn whole() -> Host {
    let graph = Graph::new(definitions().to_vec(), connections()).expect("a graph");
    Host::new(GraphFlow::new(graph).expect("a graph with states"))
}

fn nothing() -> Host {
    let graph = Graph::new(Vec::new(), []).expect("a graph of nothing");
    Host::new(GraphFlow::new(graph).expect("a graph with states"))
}

#[test]
fn a_graph_that_is_built_before_data_flows_is_the_same_as_a_whole_one() {
    let mut host = nothing();
    for (at, definition) in definitions().into_iter().enumerate() {
        assert_eq!(host.flow.add_component(definition), Ok(ComponentId(at)));
    }
    for connection in connections().into_iter().rev() {
        host.flow.add_connection(connection).expect("a connection");
    }
    assert_eq!(host, whole());
}

/// Data flows through `orders` and `big-orders`. Then `email` and `audit` come.
fn story(host: &mut Host, mut arrive: impl FnMut(&mut Host, ComponentId)) {
    for c in [ORDERS, BIG_ORDERS] {
        arrive(host, c);
        host.begins(c);
    }
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    // The join holds one record while the graph changes.
    let ticket = host.take(BIG_ORDERS);
    for c in [EMAIL, AUDIT] {
        arrive(host, c);
    }
    host.flow.process(ticket, Vec::new()).expect("one step");
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
    for c in [EMAIL, AUDIT] {
        host.begins(c);
    }
    host.push(ORDERS, 3);
    host.finishes(BIG_ORDERS);
    assert_eq!(host.finishes(EMAIL), [3]);
}

#[test]
fn a_graph_that_grows_while_data_flows_reaches_the_world_of_a_whole_one() {
    let mut fixed = whole();
    story(&mut fixed, |_, _| {});
    let mut grown = nothing();
    story(&mut grown, |host, c| {
        let definition = definitions()[c.0].clone();
        assert_eq!(host.flow.add_component(definition), Ok(c));
        for connection in connections().into_iter().filter(|k| k.reader == c) {
            host.flow.add_connection(connection).expect("a connection");
        }
    });
    assert_eq!(grown, fixed);
    assert_eq!(grown.buffered(ORDERS), [3]);
}

#[test]
fn a_connection_does_not_change_while_its_reader_has_an_object_that_has_run() {
    let mut host = whole();
    for c in [ORDERS, BIG_ORDERS, EMAIL] {
        host.begins(c);
    }
    let before = host.clone();
    let (old, new) = (from(BIG_ORDERS, EMAIL), from(ORDERS, EMAIL));
    assert_eq!(
        host.flow.add_connection(new),
        Err(GraphError::ReaderHasAnObject(new))
    );
    assert_eq!(
        host.flow.remove_connection(old),
        Err(GraphError::ReaderHasAnObject(old))
    );
    host.stops(EMAIL);
    assert_eq!(
        host.flow.add_connection(new),
        Err(GraphError::ReaderHasAnObject(new))
    );
    // `email` gets a new object with its new inputs, and begins again.
    assert_eq!(host.report(EMAIL, Lifecycle::AtRest, None), Due::Nothing);
    host.flow.add_connection(new).expect("a connection");
    host.flow
        .remove_connection(old)
        .expect("a connection that is there");
    host.begins(EMAIL);
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(EMAIL), [1]);
    // The senders did not notice.
    for c in [ORDERS, BIG_ORDERS] {
        assert_eq!(host.state(c).epoch, before.state(c).epoch);
    }
    // `big-orders` has the record still, and `email` was nothing to it any more.
    assert_eq!(host.buffered(ORDERS), [1]);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    assert!(host.buffered(BIG_ORDERS).is_empty());
}

/// The object holds nothing yet, so the component is as one that had these inputs
/// from the beginning.
#[test]
fn b1_a_reader_that_has_never_run_keeps_its_object_when_a_connection_changes() {
    let mut late = nothing();
    for definition in definitions() {
        late.flow.add_component(definition).expect("a component");
    }
    late.build(BIG_ORDERS);
    let wrong = from(AUDIT, BIG_ORDERS);
    assert!(late.flow.add_connection(wrong).is_err(), "it has no port");
    for connection in connections() {
        late.flow.add_connection(connection).expect("a connection");
    }
    let mut fixed = whole();
    fixed.build(BIG_ORDERS);
    assert_eq!(late, fixed);

    let input = connections()[0];
    late.flow.remove_connection(input).expect("it has not run");
    late.flow.add_connection(input).expect("it has not run");
    assert_eq!(late, fixed);
    // From its first start on it is refused, and also after a stop.
    late.runs(BIG_ORDERS);
    let refused = Err(GraphError::ReaderHasAnObject(input));
    assert_eq!(late.flow.remove_connection(input), refused);
    late.stops(BIG_ORDERS);
    assert_eq!(late.flow.remove_connection(input), refused);
    // A new object that keeps the data is not one that holds nothing.
    late.switches(BIG_ORDERS, true);
    assert_eq!(late.flow.remove_connection(input), refused);
    late.switches(BIG_ORDERS, false);
    assert_eq!(late.flow.remove_connection(input), Ok(()));
}

#[test]
fn a_component_with_an_object_or_a_reader_is_not_forgotten() {
    let mut host = whole();
    host.begins(ORDERS);
    host.begins(AUDIT);
    assert_eq!(
        host.flow.remove_component(AUDIT),
        Err(GraphError::HasAnObject(AUDIT))
    );
    let read = from(BIG_ORDERS, EMAIL);
    assert_eq!(
        host.flow.remove_component(BIG_ORDERS),
        Err(GraphError::HasAReader(read))
    );
    host.leaves(AUDIT);
    host.flow
        .remove_component(AUDIT)
        .expect("a component without an object");
    assert_eq!(
        host.flow.remove_component(AUDIT),
        Err(GraphError::UnknownComponent(AUDIT))
    );
    assert!(host.flow.joint(AUDIT).is_err());
    assert_eq!(host.flow.flow().graph().connections().count(), 2);
    assert_eq!(host.flow.flow().graph().components().count(), 3);
    host.push(ORDERS, 1);
}

#[test]
fn a_new_component_in_the_place_of_a_removed_one_has_nothing_of_it() {
    let mut host = whole();
    for c in [ORDERS, BIG_ORDERS, EMAIL] {
        host.begins(c);
    }
    host.push(ORDERS, 1);
    host.finishes(EMAIL);
    host.leaves(EMAIL);
    host.flow
        .remove_component(EMAIL)
        .expect("a component without an object");
    let off = drasi_graph_flow::ComponentDefinition {
        switched_on: false,
        ..definition(&[1])
    };
    assert_eq!(host.flow.add_component(off), Ok(EMAIL));
    assert!(!host.flow.joint(EMAIL).expect("a component").on);
    // It has no inputs, so it is a source. Its epoch goes on, so its records have ids of their own.
    let epoch = host.state(EMAIL).epoch;
    host.build(EMAIL);
    assert_eq!(host.state(EMAIL).epoch, epoch + 1);
    assert_eq!(host.state(EMAIL).steps, 0);
    // The others did not notice.
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
}

#[test]
fn a_place_that_is_empty_stays_in_order_when_the_flow_begins_from_that_graph() {
    let mut host = whole();
    host.flow
        .remove_component(EMAIL)
        .expect("a component without an object");
    let graph = host.flow.flow().graph().clone();
    let mut host = Host::new(GraphFlow::new(graph).expect("a graph with states"));
    host.begins(ORDERS);
    host.begins(AUDIT);
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(AUDIT), [1]);
}

/// `audit` is the first component, so the places of all other OUT ports change when it leaves the graph.
#[test]
fn c5_a_record_keeps_its_age_when_another_component_leaves_the_graph() {
    let [audit, left, right, joined] = [0, 1, 2, 3].map(ComponentId);
    let reader = drasi_graph_flow::ComponentDefinition {
        window: 5,
        ..definition(&[])
    };
    let source = || definition(&[3]);
    let graph = Graph::new(
        vec![source(), source(), source(), reader],
        [from(left, joined), from(right, joined)],
    );
    let flow = GraphFlow::new(graph.expect("a graph")).expect("a graph with states");
    let mut host = Host::new(flow);
    for c in [left, right, joined] {
        host.begins(c);
    }
    for (order, ticks) in [(1, 1), (2, 2)] {
        host.push(right, order);
        assert_eq!(host.flow.tick_by(ticks), Ok(ticks));
    }
    let ages = |host: &Host, port| [1, 2].map(|number| host.flow.flow().world().age(port, number));
    assert_eq!(ages(&host, 2), [3, 2]);
    host.flow
        .remove_component(audit)
        .expect("a component without an object");
    assert_eq!(ages(&host, 1), [3, 2]);
    assert_eq!(host.flow.window_left(joined), Ok(Some(2)));
}

#[test]
fn an_out_port_without_a_reader_keeps_nothing() {
    let mut host = nothing();
    let orders = host
        .flow
        .add_component(definition(&[1]))
        .expect("a component");
    host.begins(orders);
    for change in 1..4 {
        host.push(orders, change);
        assert!(host.buffered(orders).is_empty());
    }
    let audit = host
        .flow
        .add_component(definition(&[]))
        .expect("a component");
    host.flow
        .add_connection(from(orders, audit))
        .expect("a connection");
    host.begins(audit);
    assert_eq!(host.place(from(orders, audit)), Place::Placed);
    host.push(orders, 4);
    assert_eq!(host.finishes(audit), [4]);
}

#[test]
fn a_change_of_the_graph_that_cannot_be_is_refused_and_changes_nothing() {
    let mut host = whole();
    let before = host.clone();
    let there = from(ORDERS, BIG_ORDERS);
    assert_eq!(
        host.flow.add_connection(there),
        Err(GraphError::Repeated(there))
    );
    let nobody = from(ORDERS, ComponentId(9));
    assert_eq!(
        host.flow.add_connection(nobody),
        Err(GraphError::UnknownReader(nobody))
    );
    let no_port = Connection {
        from: PortId {
            component: ORDERS,
            port: 1,
        },
        reader: EMAIL,
    };
    assert_eq!(
        host.flow.add_connection(no_port),
        Err(GraphError::UnknownPort(no_port))
    );
    let absent = from(ORDERS, EMAIL);
    assert_eq!(
        host.flow.remove_connection(absent),
        Err(GraphError::UnknownConnection(absent))
    );
    let cycle = from(BIG_ORDERS, ORDERS);
    assert_eq!(host.flow.add_connection(cycle), Err(GraphError::Cycle));
    // S9: every buffer keeps its size in the models of a graph with states.
    let grows = drasi_graph_flow::ComponentDefinition {
        grows_before_push: true,
        ..definition(&[1])
    };
    assert_eq!(
        host.flow.add_component(grows.clone()),
        Err(GraphError::GrowsBeforePush(ComponentId(4)))
    );
    assert_eq!(host, before);
    let graph = Graph::new(vec![grows], []).expect("a graph");
    assert_eq!(
        GraphFlow::<u64>::new(graph),
        Err(GraphError::GrowsBeforePush(ComponentId(0)))
    );
}
