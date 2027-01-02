// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Replays runs of the model on the flow. `tests/runs/make_runs.py` writes the
//! runs and describes their form.
//!
//! After each step the whole world of the flow is compared with the model's.
//! Then every action is tried with every value that it can pick, on a copy of
//! the flow: the flow must refuse exactly what the guards of the model refuse,
//! and a refused action must change nothing. An example graph has bounds that
//! keep the model finite, and the flow has none, so the driver applies them.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::path::Path;

use drasi_graph_flow::{
    Action, Command, ComponentDefinition, ComponentId, Connection, Doing, FlowError, Graph,
    GraphError, Output, Phase, Place, PortId, Reason, Start, Switch, Ticket, World,
};
use serde_json::{json, Map, Value};

use crate::logged_run::{Kind, ModelLog, Situations};
use crate::random_scripts::{outside_of, Scripted};
use crate::store::{Flow, Kept};
use crate::watch::{Step, Watch};

/// What a component of the example graphs sends: its own id, the port, its epoch and its step.
pub(crate) type Payload = (usize, usize, u64, u64);

/// What was replayed.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    pub(crate) runs: usize,
    pub(crate) steps: usize,
    pub(crate) refusals: usize,
    pub(crate) actions: BTreeMap<Action, usize>,
    pub(crate) situations: Situations,
}

/// An action with the values that it picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    /// An action of one component.
    Of(Action, ComponentId),
    /// `tick`, `restartProcess`, `store` or `crash`.
    Bare(Action),
    Take(Connection),
    Command(ComponentId, Command),
    Resize(PortId, NonZeroUsize),
}

pub(crate) fn number(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("not a number: {value}"))
}

pub(crate) fn place(value: &Value) -> usize {
    usize::try_from(number(value)).expect("a small number")
}

pub(crate) fn list(value: &Value) -> &Vec<Value> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not a list: {value}"))
}

pub(crate) fn component(value: &Value) -> ComponentId {
    ComponentId(place(value))
}

fn port(value: &Value) -> PortId {
    PortId {
        component: component(&value[0]),
        port: place(&value[1]),
    }
}

pub(crate) fn connection(value: &Value) -> Connection {
    Connection {
        from: port(value),
        reader: component(&value[2]),
    }
}

fn size(value: &Value) -> NonZeroUsize {
    NonZeroUsize::new(place(value)).expect("a size that is not zero")
}

pub(crate) fn command(name: &str) -> Command {
    match name {
        "start" => Command::Start,
        "stop" => Command::Stop,
        "drain" => Command::Drain,
        _ => panic!("no such command: {name}"),
    }
}

fn command_name(command: Command) -> &'static str {
    match command {
        Command::Start => "start",
        Command::Stop => "stop",
        Command::Drain => "drain",
    }
}

fn of_port(at: PortId) -> Value {
    json!([at.component.0, at.port])
}

pub(crate) fn of_connection(at: Connection) -> Value {
    json!([at.from.component.0, at.from.port, at.reader.0])
}

/// The graph that the constants of the model say.
pub(crate) fn graph(given: &Value) -> Result<Graph, GraphError> {
    let components = (0..place(&given["n"]))
        .map(|c| {
            let has = |field: &str| list(&given[field]).contains(&json!(c));
            let ports: Vec<NonZeroUsize> = list(&given["size"])
                .iter()
                .filter(|pair| place(&pair[0][0]) == c)
                .enumerate()
                .map(|(at, pair)| {
                    assert_eq!(place(&pair[0][1]), at, "the ports are numbered from 0");
                    size(&pair[1])
                })
                .collect();
            ComponentDefinition {
                start: if has("noBootstrap") {
                    Start::Empty
                } else if has("fromProvider") {
                    Start::FromProvider
                } else {
                    Start::FromInputs
                },
                switched_on: !has("offAtFirst"),
                grows_before_push: has("grows"),
                window: number(&given["window"]),
                read_ahead: size(&given["readAhead"]),
                ports,
            }
        })
        .collect();
    Graph::new(
        components,
        list(&given["connections"]).iter().map(connection),
    )
}

/// C6: what a component of the example graph sends in its next step.
pub(crate) fn outputs<L: Kept<Payload>>(
    flow: &Flow<Payload, L>,
    skips: &Value,
    c: ComponentId,
) -> Vec<Output<Payload>> {
    let state = &flow.world().components[c.0];
    let step = state.steps + 1;
    let ports = flow.graph().ports().filter(|p| p.component == c);
    ports
        .filter(|p| !list(skips).contains(&json!([c.0, p.port, step])))
        .map(|p| Output {
            port: p.port,
            payload: (c.0, p.port, state.epoch, step),
        })
        .collect()
}

/// C8: the Source Time of the next change of a source, if the example graph has one more.
pub(crate) fn source_time<L: Kept<Payload>>(
    flow: &Flow<Payload, L>,
    times: &Value,
    c: ComponentId,
) -> Option<u64> {
    let next = flow.world().components[c.0].made + 1;
    list(times)
        .iter()
        .find(|pair| pair[0] == json!([c.0, next]))
        .map(|pair| number(&pair[1]))
}

/// The tickets that `take` gave in a run, the last one first.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tickets(Vec<Ticket>);

impl Tickets {
    pub(crate) fn add(&mut self, ticket: Ticket) {
        self.0.insert(0, ticket);
    }

    /// The ticket of the last take of the record that the component processes
    /// next, or else the last one that it got.
    pub(crate) fn of<L: Kept<Payload>>(
        &self,
        flow: &Flow<Payload, L>,
        c: ComponentId,
    ) -> Option<Ticket> {
        let mut mine = self.0.iter().filter(|t| t.connection().reader == c);
        let next = flow
            .next_record(c)
            .map(|next| (next.connection, next.record.number));
        let last = mine.clone().next();
        mine.find(|t| Some((t.connection(), t.number())) == next)
            .or(last)
            .copied()
    }

    /// The tickets that are not the one to use next: each must be refused.
    pub(crate) fn useless<'a, L: Kept<Payload>>(
        &'a self,
        flow: &'a Flow<Payload, L>,
    ) -> impl Iterator<Item = Ticket> + 'a {
        let useful = |t: &Ticket| self.of(flow, t.connection().reader) == Some(*t);
        self.0.iter().copied().filter(move |t| !useful(t))
    }
}

/// A component that never took a record has no ticket, so it cannot call `process`.
pub(crate) const NO_TICKET: FlowError = FlowError::Refused {
    action: Action::Process,
    reason: Reason::NothingToProcess,
};

/// The world of the flow, written as the model's.
pub(crate) fn world<L: Kept<Payload>>(flow: &Flow<Payload, L>, used: &Value) -> Map<String, Value> {
    fields_of(flow.graph(), flow.world(), used)
}

/// A world, written as the model's.
pub(crate) fn fields_of(graph: &Graph, world: &World<Payload>, used: &Value) -> Map<String, Value> {
    let ports: Vec<PortId> = graph.ports().collect();
    let connections: Vec<Connection> = graph.connections().collect();
    let each = |value: &dyn Fn(&drasi_graph_flow::ComponentState) -> Value| {
        Value::Array(world.components.iter().map(value).collect())
    };
    let each_port = |value: &dyn Fn(usize, &drasi_graph_flow::Buffer<Payload>) -> Value| {
        let pairs = ports.iter().zip(&world.buffers).enumerate();
        Value::Array(
            pairs
                .map(|(at, (p, b))| json!([of_port(*p), value(at, b)]))
                .collect(),
        )
    };
    // C5: the model counts an age up to the window, which every component of an example graph has.
    let window = graph.components().map(|(_, d)| d.window).max().unwrap_or(0);
    let each_reading = |value: &dyn Fn(&drasi_graph_flow::Reading) -> Value| {
        let pairs = connections.iter().zip(&world.readings);
        Value::Array(
            pairs
                .map(|(k, r)| json!([of_connection(*k), value(r)]))
                .collect(),
        )
    };
    let which = |test: &dyn Fn(&drasi_graph_flow::Reading) -> bool| {
        let pairs = connections.iter().zip(&world.readings);
        Value::Array(
            pairs
                .filter(|(_, r)| test(r))
                .map(|(k, _)| of_connection(*k))
                .collect(),
        )
    };
    let fields = json!({
        "now": world.now,
        "flow": each(&|c| json!(match c.switch {
            Switch::On => "On",
            Switch::Off => "Off",
            Switch::Draining => "Draining",
        })),
        "drainAt": each(&|c| json!(c.drain_at)),
        "failed": world.components.iter().enumerate()
            .filter(|(_, c)| c.failed).map(|(at, _)| at).collect::<Vec<_>>(),
        "phase": each(&|c| json!(match c.phase {
            Phase::New => "New",
            Phase::Loading => "Loading",
            Phase::Ready => "Ready",
        })),
        "mode": each(&|c| json!(if c.held { "Held" } else { "Working" })),
        "since": each(&|c| c.since.map_or(json!(-1), |since| json!(since))),
        "epoch": each(&|c| json!(c.epoch)),
        "steps": each(&|c| json!(c.steps)),
        "made": each(&|c| json!(c.made)),
        "buf": each_port(&|p, b| b.records.iter().map(|r| json!({
            "n": r.number, "epoch": r.epoch, "step": r.step, "t": r.source_time, "at": r.graph_time,
            "age": world.age(p, r.number).min(window),
        })).collect()),
        "size": each_port(&|_, b| json!(b.size)),
        "base": each_port(&|_, b| json!(b.base)),
        "placed": which(&|r| r.place == Place::Placed),
        "lost": which(&|r| r.place == Place::Lost),
        "off": which(&|r| r.in_error),
        "leaves": world.components.iter().enumerate()
            .filter(|(_, c)| c.leaves).map(|(at, _)| at).collect::<Vec<_>>(),
        "done": each_reading(&|r| json!(r.done)),
        "read": each_reading(&|r| json!(r.read)),
        "inside": each(&|c| c.inside.iter().map(|entry| json!({
            "k": of_connection(connections[entry.reading]), "n": entry.number,
        })).collect()),
        "waited": each(&|c| json!(c.waited)),
        "worked": each(&|c| json!(c.worked)),
        "passed": each(&|c| json!(c.passed)),
        "lates": each(&|c| json!(c.lates)),
        // These two are for the checks of the model only. What they must be follows from the rest.
        "cover": each_reading(&|r| json!(r.done)),
        "broke": [],
        // The bounds of the example graph count these. The flow does not, so the driver does.
        "used": used,
    });
    match fields {
        Value::Object(fields) => fields,
        _ => unreachable!("an object"),
    }
}

/// What the flow answers to the questions of S4, S7 and S9, written as the model's.
fn questions<L: Kept<Payload>>(flow: &Flow<Payload, L>) -> Vec<(&'static str, Value)> {
    let doing = |doing: Doing| match doing {
        Doing::Processes => "processes",
        Doing::Loads => "loads",
        Doing::Waits => "waits",
        Doing::Stopped => "stopped",
        Doing::Failed => "failed",
        Doing::Starts => "starts",
    };
    let components = flow.graph().components().map(|(id, _)| id);
    let all: Vec<&str> = components
        .map(|id| doing(flow.doing(id).expect("a component of the graph")))
        .collect();
    let (mut slow, mut to_process, mut lose) = (Vec::new(), Vec::new(), Vec::new());
    for p in flow.graph().ports() {
        for reader in flow.readers(p).expect("a port of the graph") {
            assert_eq!(doing(reader.doing), all[reader.connection.reader.0]);
            if reader.slow {
                slow.push(of_connection(reader.connection));
            }
            if let Some(left) = reader.to_process {
                to_process.push(json!([of_connection(reader.connection), left]));
            }
        }
        let at = flow.would_lose(p).expect("a port of the graph");
        lose.extend(at.into_iter().map(of_connection));
    }
    vec![
        ("doing", json!(all)),
        ("slow", json!(slow)),
        ("toProcess", json!(to_process)),
        ("wouldLose", json!(lose)),
    ]
}

struct Driver<'a, L> {
    given: &'a Value,
    flow: Flow<Payload, L>,
    tickets: Tickets,
    used: Map<String, Value>,
}

impl<'a, L: Kind> Driver<'a, L> {
    fn new(given: &'a Value) -> Self {
        let names = ["commands", "failures", "restarts", "starts", "resizes"];
        Self {
            given,
            flow: L::flow(graph(given).expect("an example graph of the model"), given),
            tickets: Tickets::default(),
            used: names
                .iter()
                .map(|name| (name.to_string(), json!(0)))
                .collect(),
        }
    }

    /// The ticket, when the call is a `take`.
    fn call(&self, flow: &mut Flow<Payload, L>, call: Call) -> Result<Option<Ticket>, FlowError> {
        match call {
            Call::Take(k) => return flow.take(k).map(Some),
            Call::Command(c, what) => flow.command(c, what),
            Call::Resize(p, n) => flow.resize(p, n),
            Call::Bare(Action::Tick) => flow.tick(),
            Call::Bare(action @ (Action::RestartProcess | Action::Store | Action::Crash)) => {
                L::own(flow, action, ComponentId(0))
            }
            Call::Of(Action::Accept, c) => L::own(flow, Action::Accept, c),
            Call::Of(Action::Create, c) => {
                let time = source_time(flow, &self.given["time"], c).unwrap_or(0);
                flow.create(c, time, outputs(flow, &self.given["skips"], c))
            }
            Call::Of(Action::Process, c) => match self.tickets.of(flow, c) {
                Some(ticket) => flow.process(ticket, outputs(flow, &self.given["skips"], c)),
                None => Err(NO_TICKET),
            },
            Call::Of(Action::Hold, c) => flow.hold(c),
            Call::Of(Action::Begin, c) => flow.begin(c),
            Call::Of(Action::OpenStreams, c) => flow.open_streams(c),
            Call::Of(Action::FinishLoad, c) => flow.finish_load(c),
            Call::Of(Action::Restart, c) => flow.restart(c),
            Call::Of(Action::FinishDrain, c) => flow.finish_drain(c),
            Call::Of(Action::Recover, c) => flow.recover(c),
            Call::Of(Action::Failure, c) => flow.failure(c),
            Call::Of(Action::StartAgain, c) => flow.start_again(c),
            Call::Of(..) | Call::Bare(_) => panic!("{call:?} lacks what the action picks"),
        }
        .map(|()| None)
    }

    /// Every action with every value that it can pick.
    fn every_call(&self) -> Vec<Call> {
        let components: Vec<ComponentId> = self.flow.graph().components().map(|c| c.0).collect();
        let mut calls = Vec::new();
        for action in L::ACTIONS.iter().copied() {
            match action {
                Action::Tick | Action::RestartProcess | Action::Store | Action::Crash => {
                    calls.push(Call::Bare(action));
                }
                Action::Take => calls.extend(self.flow.graph().connections().map(Call::Take)),
                Action::Command => {
                    for what in [Command::Start, Command::Stop, Command::Drain] {
                        calls.extend(components.iter().map(|c| Call::Command(*c, what)));
                    }
                }
                Action::Resize => {
                    for n in list(&self.given["sizes"]) {
                        calls.extend(self.flow.graph().ports().map(|p| Call::Resize(p, size(n))));
                    }
                }
                _ => calls.extend(components.iter().map(|c| Call::Of(action, *c))),
            }
        }
        calls
    }

    /// Whether the bounds of the example graph leave room for the call.
    fn in_bounds(&self, call: Call) -> bool {
        let left = |used: &str, most: &str| number(&self.used[used]) < number(&self.given[most]);
        let target = |c: ComponentId| list(&self.given["targets"]).contains(&json!(c.0));
        match call {
            Call::Of(Action::Create, c) => {
                source_time(&self.flow, &self.given["time"], c).is_some()
            }
            Call::Of(Action::Failure, c) => left("failures", "maxFailures") && target(c),
            Call::Of(Action::StartAgain, _) => left("starts", "maxStarts"),
            Call::Bare(Action::RestartProcess | Action::Crash) => left("restarts", "maxRestarts"),
            Call::Resize(..) => left("resizes", "maxResizes"),
            Call::Command(c, what) => {
                let commands = list(&self.given["commands"]);
                left("commands", "maxCommands")
                    && target(c)
                    && commands.contains(&json!(command_name(what)))
            }
            _ => true,
        }
    }

    fn count(&mut self, action: Action) {
        let name = match action {
            Action::Command => "commands",
            Action::Failure => "failures",
            Action::RestartProcess | Action::Crash => "restarts",
            Action::StartAgain => "starts",
            Action::Resize => "resizes",
            _ => return,
        };
        let used = number(&self.used[name]) + 1;
        self.used[name] = json!(used);
    }

    /// What differs between the world of the flow and the model's.
    fn differences(&self, expected: &Map<String, Value>, log: &ModelLog) -> Vec<String> {
        let actual = world(&self.flow, &Value::Object(self.used.clone()));
        let mut found = self.flow.log().differences(self.flow.graph(), log);
        let fields: BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
        for field in fields {
            let (model, code) = (expected.get(field), actual.get(field));
            if model != code {
                found.push(format!(
                    "field `{field}`: the model has {model:?}, the code {code:?}"
                ));
            }
        }
        for (p, buffer) in self.flow.graph().ports().zip(&self.flow.world().buffers) {
            for record in &buffer.records {
                let sent = (p.component.0, p.port, record.epoch, record.step);
                if record.payload != sent {
                    found.push(format!(
                        "{p:?} holds {:?} in the place of {sent:?}",
                        record.payload
                    ));
                }
            }
        }
        found
    }

    /// What differs between the guards and the answers of the flow and the model's.
    fn differences_seen(&self, seen: &Map<String, Value>, tally: &mut Tally) -> Vec<String> {
        let mut found = Vec::new();
        for (question, code) in questions(&self.flow) {
            if seen[question] != code {
                found.push(format!(
                    "`{question}`: the model has {}, the code {code}",
                    seen[question]
                ));
            }
        }
        for call in self.every_call() {
            let model = match call {
                Call::Of(action, c) => list(&seen[action.model_name()]).contains(&json!(c.0)),
                Call::Bare(action) => seen[action.model_name()] == json!(true),
                Call::Take(k) => list(&seen["take"]).contains(&of_connection(k)),
                Call::Command(c, what) => {
                    list(&seen["command"]).contains(&json!([c.0, command_name(what)]))
                }
                Call::Resize(p, n) => list(&seen["resize"]).contains(&json!([of_port(p), n.get()])),
            };
            let mut copy = self.flow.clone();
            let answer = self.call(&mut copy, call);
            let waits = Reason::WouldDropUnstored;
            if matches!(answer, Err(FlowError::Refused { reason, .. }) if reason == waits)
                && self.in_bounds(call)
            {
                let what = format!("`{}` waits (L6)", action_of(call).model_name());
                *tally.situations.entry(what).or_default() += 1;
            }
            if answer.is_err() {
                tally.refusals += 1;
                if copy != self.flow {
                    found.push(format!(
                        "{call:?} is refused ({answer:?}) and changed the state"
                    ));
                }
            }
            if (answer.is_ok() && self.in_bounds(call)) != model {
                found.push(format!(
                    "{call:?}: the model allows it: {model}, the code: {answer:?}"
                ));
            }
        }
        found.extend(self.ticks_together());
        for ticket in self.tickets.useless(&self.flow) {
            let mut copy = self.flow.clone();
            let sent = outputs(&self.flow, &self.given["skips"], ticket.connection().reader);
            tally.refusals += 1;
            if copy.process(ticket, sent).is_ok() || copy != self.flow {
                found.push(format!("{ticket:?} is not the next one, and was taken"));
            }
        }
        found
    }

    /// C5: `tick_by(n)` is n times `tick`, up to the first tick that is refused.
    fn ticks_together(&self) -> Vec<String> {
        let mut single = self.flow.clone();
        let mut found = Vec::new();
        let mut taken = 0;
        for n in 0..=6 {
            let mut together = self.flow.clone();
            let answer = together.tick_by(n);
            let expected = match (n, taken) {
                (0, _) => Ok(0),
                (_, 0) => self.flow.clone().tick().map(|()| 0),
                _ => Ok(taken),
            };
            // The number of the actions is a part of the flow too.
            if answer != expected || together != single {
                found.push(format!("tick_by({n}): {answer:?}, {taken} single ticks"));
            }
            if single.tick().is_ok() {
                taken += 1;
            }
        }
        found
    }
}

/// The call that a step of a run says.
fn call_of(name: &str, picks: &Value) -> Call {
    let action = Action::ALL
        .iter()
        .chain(Action::LOGGED)
        .copied()
        .find(|action| action.model_name() == name)
        .unwrap_or_else(|| panic!("the code has no action `{name}`"));
    match action {
        Action::Tick | Action::RestartProcess | Action::Store | Action::Crash => Call::Bare(action),
        Action::Take => Call::Take(connection(&picks["k"])),
        Action::Command => Call::Command(
            component(&picks["c"]),
            command(picks["what"].as_str().expect("a command")),
        ),
        Action::Resize => Call::Resize(port(&picks["p"]), size(&picks["n"])),
        _ => Call::Of(action, component(&picks["c"])),
    }
}

fn action_of(call: Call) -> Action {
    match call {
        Call::Of(action, _) | Call::Bare(action) => action,
        Call::Take(_) => Action::Take,
        Call::Command(..) => Action::Command,
        Call::Resize(..) => Action::Resize,
    }
}

pub(crate) fn update(fields: &mut Map<String, Value>, changes: &Value) {
    for (field, value) in changes.as_object().expect("the fields that differ") {
        fields.insert(field.clone(), value.clone());
    }
}

/// The place of what a call picks in the lists of the world.
fn step_of(graph: &Graph, call: Call) -> Step {
    let at = match call {
        Call::Of(_, c) | Call::Command(c, _) => Some(c.0),
        Call::Bare(_) => Some(0),
        Call::Take(k) => graph.connections().position(|other| other == k),
        Call::Resize(p, _) => graph.ports().position(|other| other == p),
    };
    Step::Of(
        action_of(call),
        at.expect("a connection or a port of the graph"),
    )
}

/// Replays every run of a file. After every step each property of the model is checked.
pub(crate) fn replay<L: Scripted>(path: &Path) -> Tally {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let file: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut tally = Tally::default();
    for (run, steps) in list(&file["runs"]).iter().enumerate() {
        let mut driver = Driver::<L>::new(&file["given"]);
        let mut watch = Watch::new(&driver.flow, outside_of(&file["given"]));
        let of_the_graph = L::holds(file["graph"].as_str().expect("the name of the graph"));
        let mut log = ModelLog::default();
        let (mut expected, mut seen) = (Map::new(), Map::new());
        for (at, step) in list(steps).iter().enumerate() {
            let name = step["do"].as_str().expect("the name of an action");
            let check = |found: Vec<String>| {
                assert!(
                    found.is_empty(),
                    "graph {}, seed {}, run {run}, step {at}, action `{name}` with {}:\n  {}",
                    file["graph"],
                    file["seed"],
                    step["picks"],
                    found.join("\n  ")
                );
            };
            if at > 0 {
                let call = call_of(name, &step["picks"]);
                if call == Call::Bare(Action::Crash) {
                    log.at_a_crash(&mut tally.situations);
                }
                let mut flow = driver.flow.clone();
                match driver.call(&mut flow, call) {
                    Ok(Some(ticket)) => driver.tickets.add(ticket),
                    Ok(None) => {}
                    Err(error) => check(vec![format!("the code refuses it: {error}")]),
                }
                driver.flow = flow;
                driver.count(action_of(call));
                check(watch.after(&driver.flow, step_of(driver.flow.graph(), call)));
                *tally.actions.entry(action_of(call)).or_default() += 1;
                tally.steps += 1;
            }
            update(&mut expected, &step["set"]);
            // No component leaves a graph that has no states, and the older runs do not say it.
            expected.entry("leaves").or_insert_with(|| json!([]));
            log.update(step, &expected);
            check(driver.differences(&expected, &log));
            check(watch.broken(&driver.flow, L::PROPERTIES));
            check(watch.broken(&driver.flow, &[&of_the_graph]));
            // The last step of a run has no `seen`.
            if let Some(changes) = step.get("seen") {
                update(&mut seen, changes);
                check(driver.differences_seen(&seen, &mut tally));
            }
        }
        tally.runs += 1;
    }
    assert!(tally.runs > 0, "{} has no runs", path.display());
    tally
}
