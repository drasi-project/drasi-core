// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the replay asks of the two graphs differently: how the flow of an
//! example graph begins, the actions that only one of them has, and what the
//! logged graph has beside its world: `disk`, the line of writes and the
//! changes that were accepted.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Debug;

use drasi_graph_flow::{
    Action, Arrivals, ComponentId, ComponentState, FlowError, Graph, Logged, Logging, Memory,
    Reading, Stored, World,
};
use serde_json::{json, Map, Value};

use crate::logged_begins;
use crate::model_run::{component, fields_of, list, place, update, Payload};
use crate::store::{Flow, GraphFlow, Kept, KeptLog, MemoryStore};

/// The logged graph, whose store a test can end the process at.
pub(crate) type InMemory<P> = Logged<P>;

/// The fields of the model's `disk` that A14 says are not stored, and those
/// that only the checks and the bounds of the model have.
const NOT_STORED: [&str; 10] = [
    "failed", "mode", "inside", "read", "waited", "worked", "cover", "broke", "used", "leaves",
];

/// One of the two graphs, as the replay drives it.
pub(crate) trait Kind: Kept<Payload> + PartialEq + Debug + Sized {
    const ACTIONS: &'static [Action];
    /// The actions of this graph that the model with states has beside the steps of the data.
    const OWN: &'static [Action];

    fn flow(graph: Graph, given: &Value) -> Flow<Payload, Self>;
    fn graph_flow(graph: Graph, given: &Value) -> GraphFlow<Payload, Self>;

    /// An action that only one of the graphs has.
    fn own(flow: &mut Flow<Payload, Self>, action: Action, c: ComponentId)
        -> Result<(), FlowError>;

    /// The same of the flow with the states. `in_graph` is what the definition has at a crash (LG5).
    fn own_joined(
        flow: &mut GraphFlow<Payload, Self>,
        action: Action,
        c: ComponentId,
        in_graph: &BTreeSet<ComponentId>,
    ) -> Result<(), FlowError>;

    /// The flow that a new process makes of what the store has. The memory graph has no store.
    fn of_a_new_process(_: &Flow<Payload, Self>) -> Option<Flow<Payload, Self>> {
        None
    }

    /// The same of the flow with the states.
    fn joined_of_a_new_process(
        _: &GraphFlow<Payload, Self>,
        _in_graph: &BTreeSet<ComponentId>,
    ) -> Option<GraphFlow<Payload, Self>> {
        None
    }

    /// LG2, LG3: the model's `born`.
    fn born(_flow: &GraphFlow<Payload, Self>, _c: ComponentId) -> u64 {
        0
    }

    /// What differs between the model's log and that of the flow.
    fn differences(
        _log: KeptLog<Payload, Self>,
        _graph: &Graph,
        _expected: &ModelLog,
    ) -> Vec<String> {
        Vec::new()
    }

    /// The log of a logged graph.
    fn as_logged(&self) -> Option<&InMemory<Payload>> {
        None
    }
}

impl<'a, L: Kind> KeptLog<'a, Payload, L> {
    pub(crate) fn as_logged(&self) -> Option<KeptLog<'a, Payload, InMemory<Payload>>> {
        let store = self.store;
        let log = self.log.as_logged()?;
        Some(KeptLog { log, store })
    }

    pub(crate) fn differences(&self, graph: &Graph, expected: &ModelLog) -> Vec<String> {
        L::differences(*self, graph, expected)
    }
}

impl Kind for Memory {
    const ACTIONS: &'static [Action] = Action::ALL;
    const OWN: &'static [Action] = &[];

    fn flow(graph: Graph, _given: &Value) -> Flow<Payload> {
        Flow::new(graph)
    }

    fn graph_flow(graph: Graph, _given: &Value) -> GraphFlow<Payload> {
        GraphFlow::new(graph).expect("a graph with states")
    }

    fn own(flow: &mut Flow<Payload>, action: Action, _: ComponentId) -> Result<(), FlowError> {
        match action {
            Action::RestartProcess => flow.restart_process(),
            _ => panic!("the memory graph has no {action:?}"),
        }
    }

    fn own_joined(
        _: &mut GraphFlow<Payload>,
        action: Action,
        _: ComponentId,
        _: &BTreeSet<ComponentId>,
    ) -> Result<(), FlowError> {
        panic!("the memory graph has no {action:?}")
    }
}

fn logging(given: &Value) -> Logging {
    Logging {
        ahead: place(&given["ahead"]),
        reactions: list(&given["reactions"]).iter().map(component).collect(),
    }
}

impl Kind for InMemory<Payload> {
    const ACTIONS: &'static [Action] = Action::LOGGED;
    const OWN: &'static [Action] = &[Action::Store, Action::Accept, Action::Crash];

    fn flow(graph: Graph, given: &Value) -> Flow<Payload, Self> {
        Flow::logged(graph, logging(given), MemoryStore::default()).expect("a logged graph")
    }

    fn graph_flow(graph: Graph, given: &Value) -> GraphFlow<Payload, Self> {
        GraphFlow::logged(graph, logging(given), MemoryStore::default()).expect("a logged graph")
    }

    fn own(
        flow: &mut Flow<Payload, Self>,
        action: Action,
        c: ComponentId,
    ) -> Result<(), FlowError> {
        match action {
            Action::Store => flow.store(),
            Action::Accept => flow.accept(c),
            Action::Crash => flow.crash(),
            _ => panic!("{action:?} is not an action of the logged graph only"),
        }
    }

    fn own_joined(
        flow: &mut GraphFlow<Payload, Self>,
        action: Action,
        c: ComponentId,
        in_graph: &BTreeSet<ComponentId>,
    ) -> Result<(), FlowError> {
        match action {
            Action::Store => flow.store(),
            Action::Accept => flow.accept(c),
            Action::Crash => flow.crash(in_graph),
            _ => panic!("{action:?} is not an action of the logged graph only"),
        }
    }

    fn of_a_new_process(flow: &Flow<Payload, Self>) -> Option<Flow<Payload, Self>> {
        Some(logged_begins::new_flow(flow))
    }

    fn joined_of_a_new_process(
        flow: &GraphFlow<Payload, Self>,
        in_graph: &BTreeSet<ComponentId>,
    ) -> Option<GraphFlow<Payload, Self>> {
        Some(logged_begins::new_graph_flow(flow, in_graph))
    }

    fn born(flow: &GraphFlow<Payload, Self>, c: ComponentId) -> u64 {
        flow.born(c).expect("a component of the graph")
    }

    fn as_logged(&self) -> Option<&InMemory<Payload>> {
        Some(self)
    }

    fn differences(log: KeptLog<Payload, Self>, graph: &Graph, expected: &ModelLog) -> Vec<String> {
        let mut found = Vec::new();
        let mut moment = log.store().stored().clone();
        compare(graph, "`disk`", &expected.disk, &moment, &mut found);
        if log.line().len() != expected.line.len() {
            found.push(format!(
                "the line of writes has {} steps, and the model's {}",
                log.line().len(),
                expected.line.len()
            ));
        }
        // The graph after each write is the world of the model after that step.
        for (at, (write, world)) in log.line().zip(&expected.line).enumerate() {
            moment.apply(write);
            compare(graph, &format!("line {at}"), world, &moment, &mut found);
        }
        let accepted: Vec<Option<u64>> = (0..expected.accepted.len())
            .map(|c| log.accepted(ComponentId(c)))
            .collect();
        if json!(accepted) != json!(expected.accepted) {
            found.push(format!(
                "accepted: the model has {:?}, the code {accepted:?}",
                expected.accepted
            ));
        }
        found
    }
}

/// `disk`, `line` and `accepted` of the model.
#[derive(Default)]
pub(crate) struct ModelLog {
    disk: Map<String, Value>,
    line: VecDeque<Map<String, Value>>,
    accepted: Vec<Value>,
}

/// How often the replayed runs have each situation that the wider graphs are there for.
pub(crate) type Situations = BTreeMap<String, usize>;

impl ModelLog {
    /// What the store has, and does not have, when the process ends now.
    pub(crate) fn at_a_crash(&self, found: &mut Situations) {
        let any = |field: &str| {
            let numbers = list(&self.disk[field]).iter();
            numbers.map(place).any(|n| n > 0)
        };
        for (is_there, what) in [
            (!self.line.is_empty(), "a crash that takes a step back"),
            (any("passed"), "a crash with a Source Time"),
            (any("lates"), "a crash with late records"),
            (
                !list(&self.disk["off"]).is_empty(),
                "a crash with a reader in error",
            ),
        ] {
            if is_there {
                *found.entry(what.to_string()).or_default() += 1;
            }
        }
    }

    /// Goes on by one step of a run. `world` is the model's after that step.
    pub(crate) fn update(&mut self, step: &Value, world: &Map<String, Value>) {
        let Some(changes) = step.get("disk") else {
            return;
        };
        update(&mut self.disk, changes);
        let steps = place(&step["line"]);
        match step["do"].as_str() {
            Some("crash") => self.line.clear(),
            Some("store") => {
                self.line.pop_front();
            }
            _ if steps > self.line.len() => self.line.push_back(unaged(world)),
            _ => {}
        }
        assert_eq!(self.line.len(), steps, "the line of the run");
        if let Some(accepted) = step.get("accepted") {
            self.accepted = list(accepted).clone();
        }
    }
}

/// A14, C5: the age of a record is not stored, so the line of the model has none. The model's `unaged`.
fn unaged(world: &Map<String, Value>) -> Map<String, Value> {
    let mut world = world.clone();
    let ports = world.get_mut("buf").and_then(Value::as_array_mut);
    for port in ports.expect("the buffers") {
        for record in port[1].as_array_mut().expect("the records of a port") {
            record["age"] = json!(0);
        }
    }
    world
}

/// The world that has what is stored and nothing else. No tick has passed in it.
fn world_of(graph: &Graph, stored: &Stored<Payload>) -> World<Payload> {
    let component = |row: &drasi_graph_flow::StoredComponent| ComponentState {
        switch: row.switch,
        drain_at: row.drain_at,
        failed: false,
        phase: row.phase,
        held: false,
        since: row.since,
        leaves: false,
        epoch: row.epoch,
        steps: row.steps,
        made: row.made,
        inside: VecDeque::new(),
        waited: 0,
        worked: 0,
        passed: row.passed,
        lates: row.lates,
    };
    let reading = |row: &drasi_graph_flow::StoredReading| Reading {
        place: row.place,
        in_error: row.in_error,
        done: row.done,
        read: row.done,
    };
    assert!(graph
        .components()
        .map(|c| c.0)
        .eq(stored.components.keys().copied()));
    assert!(graph.ports().eq(stored.buffers.keys().copied()));
    assert!(graph.connections().eq(stored.readings.keys().copied()));
    World {
        now: stored.graph_time,
        components: stored.components.values().map(component).collect(),
        buffers: stored.buffers.values().cloned().collect(),
        readings: stored.readings.values().map(reading).collect(),
        ticks: 0,
        arrivals: vec![Arrivals::default(); stored.buffers.len()],
    }
}

fn compare(
    graph: &Graph,
    what: &str,
    model: &Map<String, Value>,
    stored: &Stored<Payload>,
    found: &mut Vec<String>,
) {
    let code = fields_of(graph, &world_of(graph, stored), &Value::Null);
    for (field, code) in &code {
        if !NOT_STORED.contains(&field.as_str()) && model.get(field) != Some(code) {
            let model = model.get(field);
            found.push(format!(
                "{what}, field `{field}`: the model has {model:?}, the code {code}"
            ));
        }
    }
}
