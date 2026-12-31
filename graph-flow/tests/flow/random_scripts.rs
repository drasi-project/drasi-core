// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Random scripts of the flow, with fixed seeds. After every step each property
//! of `mcg.qnt` or `lcg.qnt` is checked, and before every call the guards of the
//! model say whether the flow must take it. A call that is refused must change
//! nothing, and the script goes on.
//!
//! A script now and then lets the flow come to rest: it takes only the steps
//! that the graph takes by itself, until none is left. Then all the work must be
//! done.
//!
//! The graphs are the example graphs of the models with their own bounds, the
//! same graphs without bounds, a few larger ones, and graphs that are drawn. When
//! a property does not hold, the test gives the seed and the shortest script that
//! still breaks it.
//!
//! With `DRASI_FLOW_GUARDS=off` only the properties can fail a script, and not a
//! call whose answer is another than the model's. It shows what the properties
//! find without that help.
//!
//! `DRASI_FLOW_SCRIPTS=100` runs a hundred times as many scripts, and
//! `DRASI_FLOW_SEED` begins at another seed. Run a test of this file with
//! `--no-capture` to see how often each action, each refusal and each witness came.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use drasi_graph_flow::{
    Action, ComponentDefinition, ComponentId, Connection, FlowError, Graph, Logging, Memory,
    PortId, Start, Ticket,
};
use serde_json::{json, Value};

use crate::actions::{snake_case, text};
use crate::logged_begins::Twin;
use crate::logged_run::{InMemory, Kind};
use crate::model_run::{graph, list, number, place, Payload};
use crate::properties::{
    Check, AT_THE_END, LOGGED, LOGGED_WITNESSES, OF_A_RESTART, OF_TWO_PORTS, SHARED, WITNESSES,
};
use crate::store::Flow;
use crate::view::{mixed, Disk, Outside, View};
use crate::watch::{act, Counts, Step, Watch, COMMANDS};

/// A small random function: the same seed gives the same numbers everywhere.
#[derive(Clone, Debug)]
pub(crate) struct Random {
    pub(crate) seed: u64,
    count: u64,
}

impl Random {
    pub(crate) fn new(seed: u64) -> Self {
        Self { seed, count: 0 }
    }

    /// A number below `n`.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        self.count += 1;
        usize::try_from(mixed(&[self.seed, self.count]) % n as u64).expect("a small number")
    }

    pub(crate) fn percent(&mut self, chance: usize) -> bool {
        self.below(100) < chance
    }

    pub(crate) fn one_of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }

    /// The place of one of the weights, each as often as its weight says. None when all are zero.
    pub(crate) fn weighted(&mut self, weights: &[usize]) -> Option<usize> {
        let sum: usize = weights.iter().sum();
        let mut at = if sum == 0 {
            return None;
        } else {
            self.below(sum)
        };
        weights.iter().position(|weight| {
            let here = at < *weight;
            at = at.saturating_sub(*weight);
            here
        })
    }
}

/// One line of a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// An action, the place of its component, connection or port, and the place of its command or its size.
    Call(Action, usize, usize),
    /// `process` with a ticket that an earlier `take` gave: its place among all of them.
    OldTicket(usize),
    /// The outside has this many more changes for each source.
    More(u64),
    /// The flow takes the steps that the graph takes by itself, in an order that the seed draws, until none is left.
    Rest(u64),
}

/// A graph for a script.
#[derive(Clone, Debug)]
pub(crate) struct Setup {
    pub(crate) name: String,
    pub(crate) graph: Graph,
    pub(crate) logging: Logging,
    pub(crate) outside: Outside,
    /// The constants of an example graph that bound what the user and the environment do.
    bounds: Option<Value>,
    /// What the models say of this example graph beside the properties.
    holds: Vec<Check>,
}

impl Setup {
    pub(crate) fn logged(&self) -> Value {
        let reactions: Vec<usize> = self.logging.reactions.iter().map(|c| c.0).collect();
        json!({ "ahead": self.logging.ahead, "reactions": reactions })
    }
}

/// Every connection of a list of (sender, port, reader).
fn connected(all: &[(usize, usize, usize)]) -> Vec<Connection> {
    let connection = |(sender, port, reader): &(usize, usize, usize)| Connection {
        from: PortId {
            component: ComponentId(*sender),
            port: *port,
        },
        reader: ComponentId(*reader),
    };
    all.iter().map(connection).collect()
}

fn size(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("a size that is not zero")
}

/// The components of a graph with these connections, with settings that are drawn.
/// `grows`: whether a component may grow a buffer before a push (S9).
pub(crate) fn drawn(
    name: &str,
    n: usize,
    all: &[(usize, usize, usize)],
    grows: bool,
    random: &mut Random,
) -> Setup {
    let window = random.one_of(&[0, 0, 1, 3]);
    let largest = random.one_of(&[1, 2, 3, 5]);
    let definitions = (0..n)
        .map(|c| {
            let mine = all.iter().filter(|(sender, _, _)| *sender == c);
            let ports = mine.map(|(_, port, _)| port + 1).max().unwrap_or_default();
            ComponentDefinition {
                start: random.one_of(&[
                    Start::FromInputs,
                    Start::FromInputs,
                    Start::Empty,
                    Start::FromProvider,
                ]),
                switched_on: random.percent(90),
                grows_before_push: grows && random.percent(15),
                window,
                read_ahead: size(1 + random.below(3)),
                ports: (0..ports)
                    .map(|_| size(1 + random.below(largest)))
                    .collect(),
            }
        })
        .collect();
    let reads: BTreeSet<usize> = all.iter().map(|(sender, _, _)| *sender).collect();
    let mut reactions: BTreeSet<ComponentId> = (0..n)
        .filter(|c| !reads.contains(c))
        .map(ComponentId)
        .collect();
    if random.percent(20) {
        reactions.insert(ComponentId(random.below(n)));
    }
    Setup {
        name: name.to_string(),
        graph: Graph::new(definitions, connected(all)).expect("a graph"),
        logging: Logging {
            ahead: random.one_of(&[0, 1, 1, 2, 3, 6]),
            reactions,
        },
        outside: Outside {
            changes: vec![0; n],
            drawn: Some(random.seed),
            ..Outside::default()
        },
        bounds: None,
        holds: Vec::new(),
    }
}

/// The larger graphs: a chain of six, a diamond with a reaction, one port with
/// eight readers, two sources that feed one join, and two ports to one reader.
pub(crate) const LARGER: [(&str, usize, &[(usize, usize, usize)]); 5] = [
    (
        "chain of 6",
        6,
        &[(0, 0, 1), (1, 0, 2), (2, 0, 3), (3, 0, 4), (4, 0, 5)],
    ),
    (
        "diamond",
        5,
        &[(0, 0, 1), (0, 0, 2), (1, 0, 3), (2, 0, 3), (3, 0, 4)],
    ),
    (
        "8 readers",
        9,
        &[
            (0, 0, 1),
            (0, 0, 2),
            (0, 0, 3),
            (0, 0, 4),
            (0, 0, 5),
            (0, 0, 6),
            (0, 0, 7),
            (0, 0, 8),
        ],
    ),
    ("one join", 4, &[(0, 0, 2), (1, 0, 2), (2, 0, 3)]),
    (
        "two ports",
        4,
        &[(0, 0, 1), (0, 1, 1), (0, 1, 2), (1, 0, 3), (2, 0, 3)],
    ),
];

/// A graph whose components and connections are drawn too.
pub(crate) fn drawn_graph(grows: bool, random: &mut Random) -> Setup {
    let n = 2 + random.below(6);
    let mut all = BTreeSet::new();
    for reader in 1..n {
        // A component without an input is one more source.
        for _ in 0..random.one_of(&[0, 1, 1, 1, 2, 3]) {
            all.insert((random.below(reader), 0, reader));
        }
        if random.percent(20) {
            let sender = random.below(reader);
            all.insert((sender, 0, reader));
            all.insert((sender, 1, reader));
        }
    }
    all.insert((0, 0, n - 1));
    let all: Vec<_> = all.into_iter().collect();
    drawn("drawn", n, &all, grows, random)
}

fn example(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/runs/{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
    serde_json::from_str::<Value>(&text).expect("a file of runs")["given"].clone()
}

/// What the outside gives an example graph.
pub(crate) fn outside_of(given: &Value) -> Outside {
    let triple = |v: &Value| (place(&v[0]), place(&v[1]), number(&v[2]));
    let time = |v: &Value| (place(&v[0][0]), number(&v[0][1]), number(&v[1]));
    Outside {
        changes: list(&given["changes"]).iter().map(number).collect(),
        times: list(&given["time"]).iter().map(time).collect(),
        skips: list(&given["skips"]).iter().map(triple).collect(),
        drawn: None,
    }
}

/// The checks `// check: <graph> invariant <name> holds` of a model that are not in its list of all.
pub(crate) fn holds_for(model: &str, graph: &str, known: &[&[Check]]) -> Vec<Check> {
    let start = format!("// check: {graph} invariant ");
    let model = text(&format!("../lib/spec/{model}.qnt"));
    let lines = model.lines().filter_map(|line| line.strip_prefix(&start));
    lines
        .filter_map(|line| line.split_once(" holds").map(|(name, _)| snake_case(name)))
        .filter(|name| name != "all_the_rules_hold")
        .map(|name| {
            let mut all = known.iter().flat_map(|list| list.iter());
            let check = all.find(|(known, _)| *known == name);
            *check.unwrap_or_else(|| panic!("{graph}: no function `{name}`"))
        })
        .collect()
}

/// An example graph of a model. With what the model says of it: also with the bounds of the model.
pub(crate) fn example_graph(name: &str, holds: Option<Vec<Check>>, seed: u64) -> Setup {
    let bounded = holds.is_some();
    let given = example(name);
    let mut outside = outside_of(&given);
    if !bounded {
        outside.drawn = Some(seed);
        outside.changes.fill(0);
    }
    let reactions = given.get("reactions").map(list);
    Setup {
        name: name.to_string(),
        graph: graph(&given).expect("an example graph"),
        logging: Logging {
            ahead: given.get("ahead").map_or(0, place),
            reactions: reactions
                .into_iter()
                .flatten()
                .map(|c| ComponentId(place(c)))
                .collect(),
        },
        outside,
        holds: holds.unwrap_or_default(),
        bounds: bounded.then_some(given),
    }
}

/// What the two graphs differ in for a script.
pub(crate) trait Scripted: Kind {
    /// The properties that hold in every state.
    const PROPERTIES: &'static [&'static [Check]];
    const WITNESSES: &'static [Check];

    fn holds(graph: &str) -> Vec<Check>;
    fn examples() -> Vec<String>;
}

/// The example graphs of a model.
pub(crate) fn modules(model: &str) -> Vec<String> {
    let text = text(&format!("../lib/spec/{model}.qnt"));
    let lines = text.lines().filter_map(|line| line.strip_prefix("module "));
    lines
        .filter_map(|line| line.strip_suffix(" {"))
        .filter(|name| *name != model)
        .map(str::to_string)
        .collect()
}

impl Scripted for Memory {
    const PROPERTIES: &'static [&'static [Check]] = &[SHARED, AT_THE_END, OF_A_RESTART];
    const WITNESSES: &'static [Check] = WITNESSES;

    fn holds(graph: &str) -> Vec<Check> {
        holds_for("mcg", graph, &[WITNESSES, OF_A_RESTART, OF_TWO_PORTS])
    }

    fn examples() -> Vec<String> {
        modules("mcg")
    }
}

impl Scripted for InMemory<Payload> {
    const PROPERTIES: &'static [&'static [Check]] = &[SHARED, AT_THE_END, LOGGED];
    const WITNESSES: &'static [Check] = LOGGED_WITNESSES;

    fn holds(graph: &str) -> Vec<Check> {
        holds_for("lcg", graph, &[LOGGED_WITNESSES])
    }

    fn examples() -> Vec<String> {
        modules("lcg")
    }
}

/// Whether the guards of the model allow the call now.
pub(crate) fn allowed(
    v: &View,
    disk: Option<&Disk>,
    action: Action,
    at: usize,
    with: usize,
) -> bool {
    let shared = match action {
        Action::Create => v.can_create(at),
        Action::Take => v.can_take(at),
        Action::Process => v.can_process(at),
        Action::Hold => v.can_hold(at),
        Action::Begin => v.can_begin(at),
        Action::OpenStreams => v.can_open(at),
        Action::FinishLoad => v.can_finish_load(at),
        Action::Restart => v.can_restart(at),
        Action::FinishDrain => v.can_finish_drain(at),
        Action::Recover => v.c(at).failed,
        Action::Tick => v.can_tick(),
        Action::Command => {
            let switch = v.c(at).switch;
            match COMMANDS[with] {
                drasi_graph_flow::Command::Start => switch != drasi_graph_flow::Switch::On,
                drasi_graph_flow::Command::Stop => switch != drasi_graph_flow::Switch::Off,
                drasi_graph_flow::Command::Drain => switch == drasi_graph_flow::Switch::On,
            }
        }
        Action::Failure => !v.c(at).failed,
        Action::RestartProcess | Action::Crash => true,
        Action::StartAgain => v.in_error(at),
        Action::Resize => {
            let sender = v.s.ports[at].component.0;
            !v.c(sender).failed && v.w.buffers[at].size != with
        }
        Action::Store => disk.is_some_and(|d| d.line > 0),
        Action::Accept => v.s.is_source(at) && disk.is_some_and(|d| d.accepted[at] < d.made[at]),
    };
    let stored = |d: &Disk| {
        let more = match action {
            Action::Create | Action::Process => !v.waits_for_disk_to_push(d, at),
            Action::Take => v.may_take(d, at),
            Action::Begin => v.may_take_its_place(d, at),
            Action::OpenStreams => !v.s.loads_from_inputs(at) || v.may_take_its_place(d, at),
            Action::FinishLoad => !v.s.loads_from_provider(at) || v.may_take_its_place(d, at),
            Action::Resize => !v.reduce_would_drop(d, at, with),
            _ => true,
        };
        more && (!action.is_logged() || d.has_room())
    };
    shared && disk.is_none_or(stored)
}

/// Every call that an action can pick here.
pub(crate) fn every_call(
    v: &View,
    actions: &[Action],
    sizes: &[usize],
) -> Vec<(Action, usize, usize)> {
    let mut all = Vec::new();
    for action in actions.iter().copied() {
        match action {
            Action::Tick | Action::RestartProcess | Action::Store | Action::Crash => {
                all.push((action, 0, 0));
            }
            Action::Take => all.extend(v.connections().map(|k| (action, k, 0))),
            Action::Command => {
                all.extend(
                    v.all()
                        .flat_map(|c| (0..3).map(move |what| (action, c, what))),
                );
            }
            Action::Resize => {
                let ports = v.ports();
                all.extend(ports.flat_map(|p| sizes.iter().map(move |n| (action, p, *n))));
            }
            // The outside has no more changes for this source: the flow cannot know that, so nobody calls.
            Action::Create => {
                let has_more =
                    |c: &usize| v.c(*c).made < v.outside.changes[*c] || !v.s.is_source(*c);
                all.extend(v.all().filter(has_more).map(|c| (action, c, 0)));
            }
            _ => all.extend(v.all().map(|c| (action, c, 0))),
        }
    }
    all
}

/// What the graph takes by itself, `disk` with it.
const BY_ITSELF: [Action; 13] = [
    Action::Create,
    Action::Take,
    Action::Process,
    Action::Hold,
    Action::Begin,
    Action::OpenStreams,
    Action::FinishLoad,
    Action::Restart,
    Action::FinishDrain,
    Action::Recover,
    Action::Tick,
    Action::Store,
    Action::Accept,
];

/// Why a script ended: what does not hold.
pub(crate) type Failure = Vec<String>;

/// A flow in the middle of a script.
struct Runner<'a, L> {
    setup: &'a Setup,
    flow: Flow<Payload, L>,
    /// The flow of a new process, which began with what the store had at the last crash.
    twin: Option<Twin<Flow<Payload, L>>>,
    watch: Watch,
    tickets: Vec<Ticket>,
    steps: u64,
    guards: bool,
    counts: Counts,
    /// How often the user and the environment did something, for the bounds of an example graph.
    used: [u64; 5],
}

/// The bounds of an example graph on what the user and the environment do.
fn bound(action: Action) -> Option<(usize, &'static str)> {
    match action {
        Action::Command => Some((0, "maxCommands")),
        Action::Failure => Some((1, "maxFailures")),
        Action::RestartProcess | Action::Crash => Some((2, "maxRestarts")),
        Action::StartAgain => Some((3, "maxStarts")),
        Action::Resize => Some((4, "maxResizes")),
        _ => None,
    }
}

impl<'a, L: Scripted> Runner<'a, L> {
    fn new(setup: &'a Setup) -> Self {
        let flow = L::flow(setup.graph.clone(), &setup.logged());
        Self {
            watch: Watch::new(&flow, setup.outside.clone()),
            setup,
            flow,
            twin: None,
            tickets: Vec::new(),
            steps: 0,
            guards: guards(),
            counts: Counts::default(),
            used: [0; 5],
        }
    }

    fn sizes(&self) -> Vec<usize> {
        match &self.setup.bounds {
            Some(given) => list(&given["sizes"]).iter().map(place).collect(),
            None => vec![1, 2, 3, 6],
        }
    }

    fn in_bounds(&self, (action, at, with): (Action, usize, usize)) -> bool {
        let (Some(given), Some((used, most))) = (&self.setup.bounds, bound(action)) else {
            return true;
        };
        let target = || list(&given["targets"]).contains(&json!(at));
        let picks = match action {
            Action::Command => {
                let name = ["start", "stop", "drain"][with];
                target() && list(&given["commands"]).contains(&json!(name))
            }
            Action::Failure => target(),
            _ => true,
        };
        picks && self.used[used] < number(&given[most])
    }

    /// Everything that must hold in the state that the flow is in now.
    fn check(&mut self) -> Result<(), Failure> {
        let mut broken = self.watch.broken(&self.flow, L::PROPERTIES);
        broken.extend(self.watch.broken(&self.flow, &[&self.setup.holds]));
        if !broken.is_empty() {
            return Err(broken);
        }
        let reached = self.watch.broken(&self.flow, &[L::WITNESSES]);
        for name in reached {
            self.counts.add(format!("witness {name}"), 1);
        }
        Ok(())
    }

    /// One call. The model says whether the flow must take it.
    fn call(&mut self, call: (Action, usize, usize)) -> Result<(), Failure> {
        let (action, at, with) = call;
        let must = allowed(&self.watch.view(), self.watch.disk(), action, at, with);
        let before = self.flow.clone();
        let answer = act(&mut self.flow, &self.watch.shape, &self.watch.outside, call);
        self.in_a_new_process(&before, call, answer.as_ref().map(|_| ()))?;
        let name = action.model_name();
        let guard = format!("the guard of `{name}`");
        let must = if self.guards { must } else { answer.is_ok() };
        if answer.is_err() && must {
            return Err(vec![guard]);
        }
        match answer {
            Ok(ticket) => {
                self.tickets.extend(ticket);
                self.steps += 1;
                self.counts.add(format!("action {name}"), 1);
                if let Some((used, _)) = bound(action) {
                    self.used[used] += 1;
                }
                let wrong = self.watch.after(&self.flow, Step::Of(action, at));
                let after = if wrong.is_empty() {
                    self.check()
                } else {
                    Err(wrong)
                };
                unless_wrong(must, after, guard)
            }
            Err(error) => {
                self.refused(name, &error);
                if self.flow != before {
                    return Err(vec![format!("`{name}` is refused and changes the flow")]);
                }
                Ok(())
            }
        }
    }

    /// The flow of the process that began at the last crash does the same.
    fn in_a_new_process(
        &mut self,
        before: &Flow<Payload, L>,
        call: (Action, usize, usize),
        answer: Result<(), &FlowError>,
    ) -> Result<(), Failure> {
        if let Some(twin) = &mut self.twin {
            let (shape, outside) = (&self.watch.shape, &self.watch.outside);
            let same = twin.does(&self.flow, call, answer, |flow| {
                act(flow, shape, outside, call).map(|_| ())
            });
            same.map_err(|wrong| vec![wrong])?;
            self.counts.add("a step in a new process", 1);
        }
        if call.0 == Action::Crash && answer.is_ok() {
            self.twin = L::of_a_new_process(before).map(|new| Twin::new(new, &self.flow));
            if let Some(twin) = &self.twin {
                twin.is_the_same(&self.flow).map_err(|wrong| vec![wrong])?;
                self.counts.add("a new process", 1);
            }
        }
        Ok(())
    }

    fn refused(&mut self, name: &str, error: &FlowError) {
        let why = match error {
            FlowError::Refused { reason, .. } => format!("{reason:?}"),
            FlowError::StaleTicket(_) => "StaleTicket".to_string(),
            other => format!("{other:?}"),
        };
        self.counts.add(format!("refused {name}: {why}"), 1);
        self.counts.add(format!("reason {why}"), 1);
    }

    /// A ticket whose record the component does not process next is refused.
    fn old_ticket(&mut self, at: usize) -> Result<(), Failure> {
        let Some(ticket) = self.tickets.get(at).copied() else {
            return Ok(());
        };
        let c = ticket.connection().reader;
        let next = self.flow.next_record(c).map(|next| next.ticket);
        if next == Some(ticket) {
            return Ok(());
        }
        let before = self.flow.clone();
        match self.flow.process(ticket, Vec::new()) {
            Ok(()) => Err(vec!["a ticket that is not the next is taken".to_string()]),
            Err(error) => {
                self.refused("process with an old ticket", &error);
                if self.flow == before {
                    Ok(())
                } else {
                    Err(vec!["an old ticket changes the flow".to_string()])
                }
            }
        }
    }

    /// S2, G7: the graph goes on by itself, in any order of its steps, until nothing is left to do.
    fn rest(&mut self, seed: u64) -> Result<(), Failure> {
        let mut random = Random::new(seed);
        for _ in 0..20_000 {
            let calls = self.open_calls(&BY_ITSELF);
            if calls.is_empty() {
                if self.watch.look(&self.flow, |seen| seen.is_busy()) {
                    return Err(vec!["nothing goes on, and the work is not done".to_string()]);
                }
                self.counts.add("the flow came to rest", 1);
                return Ok(());
            }
            self.call(random.one_of(&calls))?;
        }
        if !self.guards {
            return Ok(());
        }
        Err(vec!["the flow does not come to rest".to_string()])
    }

    /// The calls that the model allows now.
    fn open_calls(&self, actions: &[Action]) -> Vec<(Action, usize, usize)> {
        let v = self.watch.view();
        let known = |action: &Action| L::ACTIONS.contains(action);
        let actions: Vec<Action> = actions.iter().copied().filter(known).collect();
        let mut calls = every_call(&v, &actions, &self.sizes());
        calls.retain(|(action, at, with)| {
            let call = (*action, *at, *with);
            let takes = || {
                let copy = &mut self.flow.clone();
                act(copy, &self.watch.shape, &self.watch.outside, call).is_ok()
            };
            let open = if self.guards {
                allowed(&v, self.watch.disk(), *action, *at, *with)
            } else {
                takes()
            };
            open && self.in_bounds(call)
        });
        calls
    }

    fn line(&mut self, line: Line) -> Result<(), Failure> {
        match line {
            Line::Call(action, at, with) => self.call((action, at, with)),
            Line::OldTicket(at) => self.old_ticket(at),
            Line::More(n) => {
                let sources = (0..self.watch.shape.n).filter(|c| self.watch.shape.is_source(*c));
                for source in sources {
                    self.watch.outside.changes[source] += n;
                }
                Ok(())
            }
            Line::Rest(seed) => self.rest(seed),
        }
    }

    /// The model and the flow agree on every call that there is.
    fn try_every_call(&mut self) -> Result<(), Failure> {
        if !self.guards {
            return Ok(());
        }
        let calls = every_call(&self.watch.view(), L::ACTIONS, &self.sizes());
        for call in calls {
            let must = allowed(
                &self.watch.view(),
                self.watch.disk(),
                call.0,
                call.1,
                call.2,
            );
            let mut copy = self.flow.clone();
            let answer = act(&mut copy, &self.watch.shape, &self.watch.outside, call);
            if answer.is_ok() != must || (answer.is_err() && copy != self.flow) {
                return Err(vec![format!("the guard of `{}`", call.0.model_name())]);
            }
            if let Err(error) = answer {
                self.refused(call.0.model_name(), &error);
            }
        }
        Ok(())
    }
}

/// A call that the model does not allow and that the flow took is wrong in any
/// case. What the properties say of the state after it comes first.
pub(crate) fn unless_wrong(
    must: bool,
    after: Result<(), Failure>,
    guard: String,
) -> Result<(), Failure> {
    if must {
        return after;
    }
    let mut wrong = after.err().unwrap_or_default();
    wrong.push(guard);
    Err(wrong)
}

/// How often a script does what. Each script draws its own, so that one has a
/// slow reader, another a store that is far behind, and another many failures.
pub(crate) struct Mood {
    speeds: Vec<usize>,
    weights: Vec<(Action, usize)>,
    pub(crate) refused: usize,
}

impl Mood {
    pub(crate) fn drawn(n: usize, random: &mut Random) -> Self {
        let speeds = (0..n).map(|_| random.one_of(&[2, 20, 100, 100])).collect();
        let mut seldom = |all: &[usize]| random.one_of(all);
        let weights = vec![
            (Action::Create, seldom(&[20, 60, 200])),
            (Action::Command, seldom(&[0, 2, 15])),
            (Action::Failure, seldom(&[0, 2, 15])),
            (Action::Recover, seldom(&[10, 100])),
            (Action::RestartProcess, seldom(&[0, 0, 2])),
            (Action::StartAgain, seldom(&[5, 40, 200])),
            (Action::Resize, seldom(&[0, 0, 5, 20])),
            (Action::Store, seldom(&[10, 100, 1000])),
            (Action::Accept, seldom(&[10, 100])),
            (Action::Crash, seldom(&[0, 3, 15])),
            (Action::Tick, seldom(&[20, 100])),
        ];
        Self {
            speeds,
            weights,
            refused: random.one_of(&[2, 10, 25]),
        }
    }

    /// The weight of a call. A data step of a slow component comes seldom.
    pub(crate) fn weight(&self, v: &View, (action, at, _): (Action, usize, usize)) -> usize {
        let of_action = self.weights.iter().find(|(a, _)| *a == action);
        let weight = of_action.map_or(100, |(_, weight)| *weight);
        let speed = match action {
            Action::Take => self.speeds[v.s.links[at].reader],
            Action::Process | Action::Hold | Action::Begin | Action::OpenStreams => self.speeds[at],
            Action::FinishLoad | Action::Restart | Action::FinishDrain => self.speeds[at],
            // The user and the environment pick one of all components.
            Action::Command | Action::Failure | Action::Resize => 100 / v.s.n,
            _ => 100,
        };
        weight * speed
    }
}

/// How a script ended.
struct Ended {
    lines: Vec<Line>,
    steps: u64,
    counts: Counts,
    failure: Option<Failure>,
}

fn random_script<L: Scripted>(setup: &Setup, random: &mut Random, length: usize) -> Ended {
    let mut runner = Runner::<L>::new(setup);
    let mood = Mood::drawn(runner.watch.shape.n, random);
    let mut lines = Vec::new();
    let mut failure = runner.check().err();
    for at in 0..length {
        if failure.is_some() {
            break;
        }
        let last = at + 1 == length;
        let line = if setup.bounds.is_none() && (at == 0 || random.percent(3)) {
            Line::More(1 + random.below(8) as u64)
        } else if last || random.below(150) == 0 {
            Line::Rest(random.seed ^ at as u64)
        } else if !runner.tickets.is_empty() && random.percent(1) {
            Line::OldTicket(random.below(runner.tickets.len()))
        } else {
            let mut calls = if random.percent(mood.refused) {
                let calls = every_call(&runner.watch.view(), L::ACTIONS, &runner.sizes());
                let in_bounds = |call: &(Action, usize, usize)| runner.in_bounds(*call);
                calls.into_iter().filter(in_bounds).collect()
            } else {
                runner.open_calls(L::ACTIONS)
            };
            let v = runner.watch.view();
            let weights: Vec<usize> = calls.iter().map(|call| mood.weight(&v, *call)).collect();
            match random.weighted(&weights) {
                Some(at) => {
                    let (action, at, with) = calls.swap_remove(at);
                    Line::Call(action, at, with)
                }
                None if setup.bounds.is_none() => Line::More(2),
                None => continue,
            }
        };
        lines.push(line);
        failure = runner.line(line).err();
        if failure.is_none() && at % 16 == 0 {
            failure = runner.try_every_call().err();
        }
    }
    Ended {
        lines,
        steps: runner.steps,
        counts: runner.counts,
        failure,
    }
}

/// Runs a script that is given. Returns the first thing that does not hold.
fn given_script<L: Scripted>(setup: &Setup, lines: &[Line]) -> Option<Failure> {
    let mut runner = Runner::<L>::new(setup);
    let failed = |runner: &mut Runner<L>| {
        for line in lines {
            runner.line(*line)?;
        }
        runner.try_every_call()
    };
    failed(&mut runner).err()
}

/// The shortest script that still breaks the same: it leaves out ever smaller parts.
pub(crate) fn shortest<T: Clone>(lines: Vec<T>, breaks: impl Fn(&[T]) -> bool) -> Vec<T> {
    let mut lines = lines;
    let mut part = lines.len();
    while part > 0 {
        let mut at = 0;
        let mut shorter = false;
        while at < lines.len() {
            let mut less = lines.clone();
            less.drain(at..(at + part).min(lines.len()));
            if breaks(&less) {
                lines = less;
                shorter = true;
            } else {
                at += part;
            }
        }
        if !shorter || part > 1 {
            part /= 2;
        }
    }
    lines
}

/// Whether the answer of the flow to a call is compared with the guards of the model.
pub(crate) fn guards() -> bool {
    std::env::var_os("DRASI_FLOW_GUARDS").is_none_or(|value| value != "off")
}

/// How many times as many scripts to run, and the first seed.
pub(crate) fn campaign() -> (u64, u64) {
    let read = |name: &str, or: u64| {
        let value = std::env::var(name).ok();
        value.map_or(or, |value| value.parse().expect("a number"))
    };
    (read("DRASI_FLOW_SCRIPTS", 1), read("DRASI_FLOW_SEED", 1))
}

/// What the scripts of a test did.
#[derive(Default)]
pub(crate) struct Report {
    pub(crate) scripts: u64,
    pub(crate) steps: u64,
    pub(crate) counts: Counts,
}

impl Report {
    #[allow(clippy::print_stdout)]
    pub(crate) fn print(&self, what: &str) {
        println!("{what}: {} scripts, {} steps", self.scripts, self.steps);
        for (name, n) in &self.counts.0 {
            println!("  {n:>9}  {name}");
        }
    }

    fn run<L: Scripted>(&mut self, setup: &Setup, random: &mut Random, length: usize) {
        let ended = random_script::<L>(setup, random, length);
        self.scripts += 1;
        self.steps += ended.steps;
        self.counts.join(ended.counts);
        let Some(failure) = ended.failure else {
            return;
        };
        let first = failure[0].clone();
        let short = shortest(ended.lines, |lines| {
            given_script::<L>(setup, lines).is_some_and(|other| other.contains(&first))
        });
        panic!(
            "graph `{}`, seed {}: {failure:?}\n{:?}\n{:?}\nthe shortest script:\n{short:#?}",
            setup.name, random.seed, setup.graph, setup.logging
        );
    }
}

/// The scripts of one kind of graph.
fn scripts<L: Scripted>() -> Report {
    let (times, seed) = campaign();
    let mut report = Report::default();
    let mut next = (seed << 32..).map(Random::new);
    let mut random = || next.next().expect("there is always one more");
    for _ in 0..times {
        for name in L::examples() {
            for _ in 0..6 {
                let mut random = random();
                let setup = example_graph(&name, Some(L::holds(&name)), random.seed);
                report.run::<L>(&setup, &mut random, 60);
            }
            let mut random = random();
            let setup = example_graph(&name, None, random.seed);
            report.run::<L>(&setup, &mut random, 250);
        }
        for (name, n, all) in LARGER {
            for _ in 0..4 {
                let mut random = random();
                let setup = drawn(name, n, all, true, &mut random);
                report.run::<L>(&setup, &mut random, 250);
            }
        }
        for _ in 0..40 {
            let mut random = random();
            let setup = drawn_graph(true, &mut random);
            report.run::<L>(&setup, &mut random, 250);
        }
    }
    report
}

/// The names that begin so and that no script reached.
pub(crate) fn missing(counts: &Counts, start: &str, names: Vec<String>) -> Vec<String> {
    let names = names.into_iter().map(|name| format!("{start} {name}"));
    names.filter(|name| !counts.has(name)).collect()
}

fn reach_everything<L: Scripted>(report: &Report, reasons: &[&str]) {
    let actions = L::ACTIONS.iter().map(|a| a.model_name().to_string());
    let mut left = missing(&report.counts, "action", actions.collect());
    let witnesses = L::WITNESSES.iter().map(|(name, _)| name.to_string());
    left.extend(missing(&report.counts, "witness", witnesses.collect()));
    let reasons = reasons.iter().map(ToString::to_string).collect();
    left.extend(missing(&report.counts, "reason", reasons));
    assert!(left.is_empty(), "no script reached {left:?}");
}

/// The reasons to refuse a call in both graphs, and those of the logged graph.
const REASONS: [&str; 26] = [
    "Failed",
    "InError",
    "SwitchedOff",
    "NotStarted",
    "LostItsPlace",
    "WaitsForASender",
    "IsASource",
    "IsNotASource",
    "InsideBufferFull",
    "NotNext",
    "NothingToProcess",
    "DrainIsOver",
    "WorkLeft",
    "NoSenderCeased",
    "HasStarted",
    "OtherStart",
    "SenderHasNoState",
    "NotLoading",
    "HasItsPlace",
    "NotDraining",
    "HasNotFailed",
    "TimeChangesNothing",
    "SwitchIsThere",
    "NotInError",
    "SameSize",
    "StaleTicket",
];
const LOGGED_REASONS: [&str; 6] = [
    "LineIsFull",
    "RecordNotStored",
    "SenderNotStored",
    "WouldDropUnstored",
    "NothingToStore",
    "NothingToAccept",
];

#[test]
fn the_properties_hold_in_random_scripts_of_the_memory_graph() {
    let report = scripts::<Memory>();
    report.print("the memory graph");
    reach_everything::<Memory>(&report, &REASONS);
}

#[test]
fn the_properties_hold_in_random_scripts_of_the_logged_graph() {
    let report = scripts::<InMemory<Payload>>();
    report.print("the logged graph");
    let reasons = [&REASONS[..], &LOGGED_REASONS[..]].concat();
    reach_everything::<InMemory<Payload>>(&report, &reasons);
    for what in ["a new process", "a step in a new process"] {
        assert!(report.counts.has(what), "no script reached {what}");
    }
}
