// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The observer sees every action that the runner takes on the flow, in order.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::contract::prelude::*;
use drasi_graph_flow::{
    ComponentId as At, Connection, FlowError, Graph, GraphFlow, Log, Logged, Output, PortId,
    Stored, World,
};
use drasi_graph_runner::{Began, Command, Observed, Start};
use drasi_scripted_components::{Keep, ScriptedBootstrapProvider, ScriptedReaction};

use crate::host::{id, quiet, Host, BEGIN};

type Replayed = GraphFlow<RecordId, Logged<RecordId, ()>>;

/// Whose place it is, by the lasting names: the id, whether it is for notices, and the OUT ports.
#[derive(Clone)]
struct Place {
    id: (ComponentId, bool),
    out_ports: Vec<String>,
}

/// The two kinds of a flow (M1). A runner has one of them.
enum Either {
    Memory(GraphFlow<RecordId>),
    Logged(Box<Replayed>),
}

/// The same call to either flow.
macro_rules! either {
    ($self:expr, $flow:ident => $call:expr) => {
        match $self {
            Either::Memory($flow) => $call,
            Either::Logged($flow) => $call,
        }
    };
}

/// What was observed, taken on another flow, with a store of its own.
struct Replay {
    flow: Either,
    stored: Stored<RecordId, ()>,
    /// The writes that `stored` has, of all processes.
    writes: u64,
    places: BTreeMap<At, Place>,
    in_ports: BTreeMap<Connection, String>,
    /// The epoch in the ids of the records of each component and epoch of the flow.
    epochs: BTreeMap<((ComponentId, bool), u64), u64>,
    /// The epochs of a memory graph.
    count: Epochs,
}

/// The count of the epochs of a memory graph. The first epoch of the flow is twice the time at
/// which the runner was made, and each later one has two more (C9). A component that is added
/// after another one has left counts after the epochs of that one.
#[derive(Default)]
struct Epochs {
    given: u64,
    after: BTreeMap<At, u64>,
}

impl Epochs {
    /// Before the flow takes the action.
    fn sees(&mut self, action: &Observed, world: &World<RecordId>) {
        match action {
            Observed::Added { component, .. } => {
                self.after.insert(*component, self.given);
            }
            Observed::Removed(component) | Observed::ChangedInPlace { component, .. } => {
                let count = self.after[component] + world.components[component.0].epoch;
                self.given = self.given.max(count);
            }
            _ => {}
        }
    }

    fn is_right(&self, component: At, record: u64, epoch: u64) {
        let after = self.after[&component];
        assert_eq!(epoch, 2 * (BEGIN.as_millis() + after + record - 1));
    }
}

fn outputs(records: Vec<(usize, RecordId)>) -> Vec<Output<RecordId>> {
    let records = records.into_iter();
    records
        .map(|(port, payload)| Output { port, payload })
        .collect()
}

impl Replay {
    fn new() -> Self {
        let empty = Graph::new(Vec::new(), []).expect("a graph");
        Self {
            flow: Either::Memory(GraphFlow::new(empty).expect("a flow")),
            stored: Stored::default(),
            writes: 0,
            places: BTreeMap::new(),
            in_ports: BTreeMap::new(),
            epochs: BTreeMap::new(),
            count: Epochs::default(),
        }
    }

    fn world(&self) -> &World<RecordId> {
        either!(&self.flow, flow => flow.flow().world())
    }

    /// L1: the store has the next write of the flow.
    fn stores(&mut self) -> u64 {
        let Either::Logged(flow) = &mut self.flow else {
            panic!("a memory graph has no store");
        };
        let write = flow.next_write().expect("a write on the line");
        self.stored.apply(&write);
        self.writes += 1;
        assert_eq!(flow.store(write.number), Ok(()));
        write.number
    }

    /// L4: a process begins with what the store has. The one before may have had no answer to
    /// a write that the store took.
    fn begins(&mut self, began: Began) {
        while self.writes < began.writes {
            self.stores();
        }
        assert_eq!(self.writes, began.writes);
        let places = began.places.into_iter().map(|place| {
            let id = (place.id, place.is_for_notices);
            let out_ports = place.out_ports;
            (place.component, Place { id, out_ports })
        });
        let places: BTreeMap<_, _> = places.collect();
        let stored = self.in_other_places(&places, &began.in_ports);
        let graph_time = began.graph_time.as_millis();
        let (graph, logging) = (began.graph, began.logging);
        let flow = GraphFlow::logged(graph, logging, &stored, graph_time, &began.in_graph);
        self.flow = Either::Logged(Box::new(flow.expect("the flow begins")));
        (self.stored, self.places, self.in_ports) = (stored, places, began.in_ports);
    }

    /// The store has lasting names, so what it has is found at the places of a new process.
    fn in_other_places(
        &self,
        places: &BTreeMap<At, Place>,
        in_ports: &BTreeMap<Connection, String>,
    ) -> Stored<RecordId, ()> {
        let at = |old: At| {
            let id = &self.places.get(&old)?.id;
            let mut all = places.iter();
            all.find(|(_, place)| place.id == *id).map(|(at, _)| *at)
        };
        let port = |old: PortId| {
            let component = at(old.component)?;
            let name = self.places[&old.component].out_ports.get(old.port)?;
            let mut names = places[&component].out_ports.iter();
            let port = names.position(|it| it == name)?;
            Some(PortId { component, port })
        };
        let connection = |old: &Connection| {
            let (from, reader) = (port(old.from)?, at(old.reader)?);
            let new = Connection { from, reader };
            // With another IN port it is another input.
            (in_ports.get(&new) == self.in_ports.get(old)).then_some(new)
        };
        let old = &self.stored;
        let mut new = Stored {
            begun: old.begun,
            graph_time: old.graph_time,
            ..Stored::default()
        };
        let components = old.components.iter();
        new.components = components
            .map(|(c, row)| (at(*c).expect("a place for all that the store has"), *row))
            .collect();
        let epochs = old.epochs.iter();
        new.epochs = epochs
            .filter_map(|(c, row)| Some((at(*c)?, *row)))
            .collect();
        let buffers = old.buffers.iter();
        new.buffers = buffers
            .map(|(p, row)| (port(*p).expect("a port"), row.clone()))
            .collect();
        let readings = old.readings.iter();
        new.readings = readings
            .filter_map(|(k, row)| Some((connection(k)?, *row)))
            .collect();
        new
    }

    /// Takes the same action.
    fn takes(&mut self, action: Observed) {
        if matches!(self.flow, Either::Memory(_)) {
            self.count
                .sees(&action, either!(&self.flow, flow => flow.flow().world()));
        }
        let shown = format!("{action:?}");
        let taken = match action {
            Observed::Began(began) => {
                self.begins(*began);
                Ok(())
            }
            Observed::Stored(number) => {
                assert_eq!(self.stores(), number);
                Ok(())
            }
            Observed::Accepted(source) => match &mut self.flow {
                Either::Memory(_) => panic!("{shown}"),
                Either::Logged(flow) => flow.accept(source),
            },
            Observed::Added {
                component,
                id,
                is_for_notices,
                out_ports,
                definition,
                is_reaction,
                ..
            } => {
                let id = (id, is_for_notices);
                self.places.insert(component, Place { id, out_ports });
                let added = match &mut self.flow {
                    Either::Memory(flow) => flow.add_component(definition),
                    Either::Logged(flow) => flow.add_component(definition, is_reaction),
                };
                assert_eq!(added, Ok(component));
                Ok(())
            }
            Observed::Removed(component) => {
                let removed = either!(&mut self.flow, flow => flow.remove_component(component));
                removed.expect("removed");
                Ok(())
            }
            Observed::Connected(connection, in_port) => {
                self.in_ports.insert(connection, in_port);
                let added = either!(&mut self.flow, flow => flow.add_connection(connection));
                added.expect("connected");
                Ok(())
            }
            Observed::Disconnected(connection) => {
                let removed = either!(&mut self.flow, flow => flow.remove_connection(connection));
                removed.expect("disconnected");
                Ok(())
            }
            Observed::ChangedInPlace {
                component,
                out_ports,
                in_ports,
                change,
            } => {
                let place = self.places.get_mut(&component);
                place.expect("a component").out_ports = out_ports;
                // The store can have a connection of before, so its name stays.
                let of_readers = self.in_ports.iter();
                let moved = of_readers.filter_map(|(k, name)| {
                    let mut k = *k;
                    (k.from.component == component).then_some(())?;
                    k.from.port = *change.ports_that_stay.get(&k.from.port)?;
                    Some((k, name.clone()))
                });
                let moved: Vec<_> = moved.collect();
                let inputs = change.inputs.iter().map(|from| Connection {
                    from: *from,
                    reader: component,
                });
                self.in_ports
                    .extend(moved.into_iter().chain(inputs.zip(in_ports)));
                let changed =
                    either!(&mut self.flow, flow => flow.change_component(component, change));
                changed.expect("changed");
                Ok(())
            }
            Observed::Changed {
                component,
                report,
                due,
            } => {
                let changed = either!(&mut self.flow, flow => flow.changed(component, report));
                match due {
                    Some(due) => assert_eq!(changed, Ok(due), "{shown}"),
                    None => assert!(changed.is_err_and(|it| it.waits_for_the_store()), "{shown}"),
                }
                Ok(())
            }
            action => either!(&mut self.flow, flow => replay(flow, action)),
        };
        assert_eq!(taken, Ok(()), "{shown}");
    }

    /// The number that the runner puts into an id is the number that the flow gives. In a memory
    /// graph the epoch is the one of the count (C9). In a logged one, one epoch of a component
    /// has one epoch in all of its ids, in every process (A16, C9).
    fn ids_are_right(&mut self) {
        let ports: Vec<_> = either!(&self.flow, flow => flow.flow().graph().ports().collect());
        let buffers = either!(&self.flow, flow => &flow.flow().world().buffers);
        for (port, buffer) in ports.iter().zip(buffers) {
            for record in &buffer.records {
                let place = record.payload.position();
                assert_eq!(place.number(), record.number);
                // The outputs have the even numbers, and the loads the odd ones.
                assert_eq!(place.epoch() % 2, 0);
                if matches!(self.flow, Either::Memory(_)) {
                    // A component that is added again counts its epochs from 1 again.
                    self.count
                        .is_right(port.component, record.epoch, place.epoch());
                    continue;
                }
                let of = (self.places[&port.component].id.clone(), record.epoch);
                let before = self.epochs.insert(of, place.epoch());
                assert!(before.is_none_or(|before| before == place.epoch()));
            }
        }
    }
}

/// An action on the data, which is the same in both kinds of a flow.
fn replay<L>(flow: &mut GraphFlow<RecordId, L>, action: Observed) -> Result<(), FlowError>
where
    L: Log<RecordId>,
{
    match action {
        Observed::Leaves(component) => flow.leaves(component),
        Observed::Stays(component) => flow.stays(component),
        Observed::Command(component, command) => flow.command(component, command),
        Observed::WritesNoChange(component) => flow.writes_no_change(component),
        Observed::Create {
            source,
            source_time,
            records,
        } => flow.create(source, source_time, outputs(records)),
        Observed::Take { connection, number } => flow
            .take(connection)
            .map(|ticket| assert_eq!(ticket.number(), number)),
        Observed::Process {
            connection,
            number,
            records,
        } => {
            let next = flow
                .flow()
                .next_record(connection.reader)
                .expect("a record");
            assert_eq!((next.connection, next.record.number), (connection, number));
            let ticket = next.ticket;
            flow.process(ticket, outputs(records))
        }
        Observed::Hold(component) => flow.hold(component),
        Observed::Begin(component) => flow.begin(component),
        Observed::OpenStreams(component) => flow.open_streams(component),
        Observed::FinishLoad(component) => flow.finish_load(component),
        Observed::Tick(ticks) => (0..ticks).try_for_each(|_| flow.tick()),
        Observed::Restart(component) => flow.restart(component),
        Observed::FinishDrain(component) => flow.finish_drain(component),
        Observed::Resize(port, size) => flow.resize(port, size),
        other => panic!("no action on the data: {other:?}"),
    }
}

/// Replays everything that the runner did, and that of the processes before it, and returns the
/// names of the actions. `names` are components of which the last process has the place.
pub fn replays(host: &mut Host, names: &[&str]) -> BTreeSet<String> {
    let mut replay = Replay::new();
    let mut kinds = BTreeSet::new();
    while let Ok(action) = host.observed.try_recv() {
        let shown = format!("{action:?}");
        let name = shown.split(['(', ' ']).next().unwrap_or_default();
        kinds.insert(name.to_owned());
        replay.takes(action);
        replay.ids_are_right();
    }
    // The replayed flow stands where the runner's flow stands.
    for name in names {
        let mut places = replay.places.iter();
        let at = places.find(|(_, place)| place.id == (id(name), false));
        let (at, place) = at.expect("a component");
        let (at, names) = (*at, &place.out_ports);
        let doing = either!(&replay.flow, flow => flow.flow().doing(at));
        assert_eq!(doing, Ok(host.flow_of(name).doing), "{name}");
        // Every buffer and every reader too.
        let ports = host.runner.ports_of(&id(name)).expect("the ports").outputs;
        for (declared, now) in ports.iter().enumerate() {
            // The flow of a logged graph can have the ports in another order.
            let port = match &replay.flow {
                Either::Memory(_) => declared,
                Either::Logged(_) => {
                    let port = names.iter().position(|port| *port == now.name);
                    port.expect("the port")
                }
            };
            let port = PortId {
                component: at,
                port,
            };
            let all: Vec<_> = either!(&replay.flow, flow => flow.flow().graph().ports().collect());
            let buffer = all.iter().position(|it| *it == port).expect("the port");
            let buffer = &replay.world().buffers[buffer];
            let held = buffer.records.len();
            let sent = buffer.base + u64::try_from(held).expect("a count");
            assert_eq!(
                (held, sent, buffer.size),
                (now.held, now.sent, now.size),
                "{name}"
            );
        }
    }
    if let (Either::Logged(flow), Some(line)) =
        (&replay.flow, host.runner.line().expect("it works"))
    {
        assert_eq!(flow.flow().log().line().len(), line.not_stored);
    }
    kinds
}

#[tokio::test(start_paused = true)]
async fn c5_b2_b3_the_actions_of_a_join_and_of_a_load_replay_on_a_new_flow() {
    let mut host = Host::joined(Duration::from_millis(20)).await;
    host.script("left").keep(Keep::Last);
    host.push_at("right", "20", 20).await;
    sleep(Duration::from_millis(7)).await;
    host.push_at("left", "10", 10).await;
    host.starts::<ScriptedReaction>("email", "left", Start::FromInputs)
        .await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    let history = Start::FromProvider(id("history"));
    host.starts::<ScriptedReaction>("log", "right", history)
        .await;
    host.push_at("left", "30", 30).await;
    host.push_at("right", "40", 40).await;
    sleep(Duration::from_millis(50)).await;
    assert_eq!(host.received("joined"), ["10", "20", "30", "40"]);
    let names = [
        "left", "right", "joined", "audit", "email", "history", "log",
    ];
    let kinds = replays(&mut host, &names);
    for kind in ["Tick", "OpenStreams", "FinishLoad"] {
        assert!(kinds.contains(kind), "{kinds:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn c9_the_actions_that_were_observed_replay_on_a_new_flow() {
    let mut host = Host::new();
    host.source("orders", 2).await;
    host.model("big-orders", "orders", 2).await;
    host.reaction("email", "big-orders").await;
    host.reaction("audit", "orders").await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    quiet().await;
    // `email` loses its place, and later it starts again.
    for order in ["2", "3"] {
        host.push(order).await.expect("a push");
        quiet().await;
    }
    host.failure("email").await;
    drop(gate);
    host.fail("email").await;
    host.start("email").await;
    let port = host.script("orders").port("out").await.expect("a port");
    port.resize(4).await.expect("a larger buffer");
    // A drain, a wait, a switch, a failure and a new object.
    model.fail_step(1, Error::retryable("no answer"));
    host.push("4").await.expect("a push");
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    host.build("big-orders", false);
    host.start("big-orders").await;
    let gate = host.script("audit").hold_step();
    host.push("5").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.command("audit", Command::Drain);
    gate.release();
    quiet().await;
    host.stop("orders").await;
    quiet().await;
    host.stop("audit").await;
    host.leaves("audit").await;

    let kinds = replays(&mut host, &["orders", "big-orders", "email", "audit"]);
    let expected = [
        "Added",
        "Begin",
        "Changed",
        "Command",
        "Connected",
        "Create",
        "FinishDrain",
        "Hold",
        "Process",
        "Resize",
        "Restart",
        "Take",
    ];
    assert_eq!(
        kinds.iter().collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
}
