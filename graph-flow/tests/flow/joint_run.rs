// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Replays runs of `graph_flow.qnt` and `unit_flow.qnt` on the flow with the
//! states of the components, as the graph would drive it.
//!
//! The states come from the run. A step of the states is a report for each
//! component whose report changed. The model then takes its steps `follow`, and
//! the driver calls `changed` once for all of them that are of one component.
//! So after each step the driver compares the world and the joint state, except
//! between two steps `follow` of one component. After each step of the data it
//! also tries every call that can be made.
//!
//! In a run of `graph_flow_logged.qnt` the store can take a step, or the process
//! can end, between two steps `follow` of one component. So there the driver
//! calls `follow` once for each of them, and compares after every step.
//!
//! P5: the run also says that the graph has begun to remove a component. The
//! driver says so before the next step `follow`. The code then knows at once who
//! leaves for good, and the model one step `follow` later. So who leaves is
//! compared when the model has followed everything.
//!
//! G4: the code does not let a component that is paused finish its work when it
//! is stopped. So a run ends here where the model does that ([`FINISHES`]).

use std::collections::BTreeSet;
use std::path::Path;

use drasi_graph_flow::{
    Action, Command, ComponentId, Due, FlowError, Followed, Graph, GraphError, Lifecycle, Object,
    Report, Switch, Ticket,
};
use serde_json::{json, Map, Value};

use crate::actions::{snake_case, text};
use crate::logged_run::{Kind, ModelLog, Situations};
use crate::model_run::{
    command, component, connection, graph, list, of_connection, outputs, place, source_time,
    update, world, Payload, Tickets, NO_TICKET,
};
use crate::properties::{JointCheck, Says, OF_A_REMOVAL};
use crate::random_scripts::outside_of;
use crate::random_states::Joined;
use crate::store::GraphFlow;
use crate::watch::{JointWatch, Step};

/// What was replayed.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    pub(crate) runs: usize,
    pub(crate) steps: usize,
    pub(crate) refusals: usize,
    /// Each step of the data and each command, what a `follow` did, and what was due.
    pub(crate) kinds: BTreeSet<String>,
    pub(crate) situations: Situations,
}

/// The code does not do this step yet.
pub(crate) const FINISHES: &str = "a paused component finishes its work";

/// The steps of the data that the two models with states take.
pub(crate) const DATA: [Action; 10] = [
    Action::Create,
    Action::Take,
    Action::Process,
    Action::Hold,
    Action::Begin,
    Action::OpenStreams,
    Action::FinishLoad,
    Action::Restart,
    Action::FinishDrain,
    Action::Tick,
];

struct Driver<'a, L> {
    given: &'a Value,
    user_has_switches: bool,
    code: GraphFlow<Payload, L>,
    tickets: Tickets,
    /// The last number that an object got, and the last report of each component.
    objects: u64,
    reports: Vec<Report>,
    /// The errors that a start ended. The model counts them in its world.
    starts: u64,
    /// The crashes, which the model counts there too.
    crashes: u64,
}

impl<L: Kind> Driver<'_, L> {
    fn data(
        &self,
        code: &mut GraphFlow<Payload, L>,
        action: Action,
        pick: &Value,
    ) -> Result<Option<Ticket>, FlowError> {
        let sent = |c| outputs(self.code.flow(), &self.given["skips"], c);
        match action {
            Action::Take => return code.take(connection(pick)).map(Some),
            Action::Tick => code.tick(),
            Action::Create => {
                let c = component(pick);
                let time = source_time(self.code.flow(), &self.given["time"], c);
                code.create(c, time.unwrap_or(0), sent(c))
            }
            Action::Process => {
                let c = component(pick);
                let ticket = self.tickets.of(self.code.flow(), c).ok_or(NO_TICKET)?;
                code.process(ticket, sent(c))
            }
            Action::Hold => code.hold(component(pick)),
            Action::Begin => code.begin(component(pick)),
            Action::OpenStreams => code.open_streams(component(pick)),
            Action::FinishLoad => code.finish_load(component(pick)),
            Action::Restart => code.restart(component(pick)),
            Action::FinishDrain => code.finish_drain(component(pick)),
            _ => panic!("{action:?} is not a step of the data"),
        }
        .map(|()| None)
    }

    /// What the graph would say of a component. The run has the state, the
    /// object and what the model found; the driver gives each object its number.
    fn report(&mut self, c: usize, seen: &Map<String, Value>) -> Report {
        let said = &seen["reports"][c];
        let before = self.reports[c];
        let abort = said[1] == json!(true) || is_given_up(c, seen);
        let lifecycle = match said[0].as_str().expect("a state") {
            "NotInGraph" => Lifecycle::NotInGraph,
            "Running" => Lifecycle::Running,
            // The model says how `stop` was called only in the step of the call.
            "Stopping" => Lifecycle::Stopping {
                abort: abort || before.lifecycle == (Lifecycle::Stopping { abort: true }),
            },
            _ => Lifecycle::AtRest,
        };
        let event = seen["events"][c][1].as_str().expect("an event");
        let object = (said[2] == json!(true)).then(|| {
            if matches!(event, "new" | "exchanged") {
                self.objects += 1;
            }
            match before.object {
                Some(object) if event != "exchanged" => object,
                _ => Object {
                    number: self.objects,
                    keeps_data: list(&self.given["keeps"]).contains(&json!(c)),
                },
            }
        });
        let report = Report { lifecycle, object };
        self.reports[c] = report;
        report
    }

    /// P5: what the graph has begun to remove, and what it has put back. One that is not in the
    /// graph any more stays gone.
    fn says_who_leaves(&mut self, seen: &Map<String, Value>) -> Result<(), FlowError> {
        let in_graph = in_graph(seen);
        for (c, says) in says(seen).into_iter().enumerate() {
            let id = ComponentId(c);
            let told = self.code.joint(id)?.removed;
            if says.removed && !told {
                self.code.leaves(id)?;
            } else if !says.removed && told && in_graph.contains(&id) {
                self.code.stays(id)?;
            }
        }
        Ok(())
    }

    fn differences(
        &self,
        expected: &Map<String, Value>,
        joint: &Map<String, Value>,
        log: &ModelLog,
        in_step: bool,
    ) -> Vec<String> {
        let used = json!({
            "commands": 0, "failures": 0, "restarts": self.crashes, "resizes": 0, "starts": self.starts,
        });
        let mut actual = world(self.code.flow(), &used);
        let mut all = expected.clone();
        if !in_step {
            actual.remove("leaves");
            all.remove("leaves");
        }
        let joints: Vec<_> = (0..self.reports.len())
            .map(|c| *self.code.joint(ComponentId(c)).expect("a component"))
            .collect();
        let which = |test: &dyn Fn(&drasi_graph_flow::Joint) -> bool| {
            json!((0..joints.len())
                .filter(|c| test(&joints[*c]))
                .collect::<Vec<_>>())
        };
        for (field, value) in joint {
            all.insert(format!("joint {field}"), value.clone());
            let code = match field.as_str() {
                "on" => which(&|j| j.on),
                "live" => which(&|j| j.object.is_some()),
                "fresh" => which(&|j| j.fresh),
                "errors" => which(&|j| j.failed_for_its_error),
                "born" => json!((0..joints.len())
                    .map(|c| L::born(&self.code, ComponentId(c)))
                    .collect::<Vec<_>>()),
                _ => panic!("no such field: {field}"),
            };
            actual.insert(format!("joint {field}"), code);
        }
        let mut found = {
            let flow = self.code.flow();
            flow.log().differences(flow.graph(), log)
        };
        let fields: BTreeSet<&String> = all.keys().chain(actual.keys()).collect();
        let differ = fields
            .into_iter()
            .filter(|field| all.get(*field) != actual.get(*field))
            .map(|field| {
                let (model, code) = (all.get(field), actual.get(field));
                format!("field `{field}`: the model has {model:?}, the code {code:?}")
            });
        found.extend(differ);
        found
    }

    /// What differs between the model's guards and the answers of the code, in
    /// a state where the flow has followed every component.
    fn differences_seen(&self, seen: &Map<String, Value>, tally: &mut Tally) -> Vec<String> {
        let mut found = Vec::new();
        let mut say = |what: String, model: bool, code: Result<(), FlowError>, changed: bool| {
            if code.is_err() {
                tally.refusals += 1;
            }
            if model != code.is_ok() || (code.is_err() && changed) {
                found.push(format!(
                    "{what}: the model allows it: {model}, the code: {code:?}, and changed the state: {changed}"
                ));
            }
        };
        let components: Vec<Value> = (0..self.reports.len()).map(|c| json!(c)).collect();
        for action in DATA {
            let name = action.model_name();
            let picks = match action {
                Action::Take => {
                    let all = self.code.flow().graph().connections();
                    all.map(of_connection).collect()
                }
                Action::Tick => vec![Value::Null],
                _ => components.clone(),
            };
            for pick in picks {
                let model = match action {
                    Action::Tick => seen[name] == json!(true),
                    _ => list(&seen[name]).contains(&pick),
                };
                let mut copy = self.code.clone();
                let mut answer = self.data(&mut copy, action, &pick).map(|_| ());
                let changed = copy != self.code;
                // The example graph bounds the changes of a source, and the code does not.
                if action == Action::Create
                    && source_time(self.code.flow(), &self.given["time"], component(&pick))
                        .is_none()
                {
                    answer = Err(FlowError::Exhausted);
                    say(format!("`{name}` {pick}"), model, answer, false);
                } else {
                    say(format!("`{name}` {pick}"), model, answer, changed);
                }
            }
        }
        let in_graph = in_graph(seen);
        for action in L::OWN {
            let picks = if *action == Action::Accept {
                components.clone()
            } else {
                vec![json!(0)]
            };
            for pick in picks {
                let seen = &seen[action.model_name()];
                let model = seen.as_bool().unwrap_or_else(|| list(seen).contains(&pick));
                // The example graph bounds the crashes, and the code does not.
                if *action == Action::Crash && !model {
                    continue;
                }
                let mut copy = self.code.clone();
                let answer = L::own_joined(&mut copy, *action, component(&pick), &in_graph);
                let what = format!("`{}` {pick}", action.model_name());
                say(what, model, answer, copy != self.code);
            }
        }
        for ticket in self.tickets.useless(self.code.flow()) {
            let mut copy = self.code.clone();
            let sent = outputs(
                self.code.flow(),
                &self.given["skips"],
                ticket.connection().reader,
            );
            let answer = copy.process(ticket, sent);
            say(format!("{ticket:?}"), false, answer, copy != self.code);
        }
        // `unit_flow.qnt` has no switch of the user.
        let commands: &[&str] = if self.user_has_switches {
            &["start", "stop", "drain"]
        } else {
            &[]
        };
        for what in commands {
            for c in &components {
                let mut copy = self.code.clone();
                let answer = copy.command(component(c), command(what));
                let model = list(&seen["command"]).contains(&json!([c, what]));
                say(format!("`{what}` {c}"), model, answer, copy != self.code);
            }
        }
        for c in &components {
            let model = list(&seen["mayReturn"]).contains(c);
            if self.code.stop_may_return(component(c)) != Ok(model) {
                found.push(format!(
                    "the `stop` of {c} may return: the model says {model}"
                ));
            }
        }
        found
    }
}

/// The components for which the model's `follow` has something to do of their state, their object
/// or their error.
fn with_events(seen: &Map<String, Value>) -> Vec<usize> {
    let due = |events: &Value| list(events).iter().any(|event| event != &json!(""));
    let events = list(&seen["events"]).iter().enumerate();
    events.filter(|(_, e)| due(e)).map(|(c, _)| c).collect()
}

/// The same, with those of which the model's flow does not know yet that they leave or are
/// paused. The model's `behind`.
fn behind(seen: &Map<String, Value>) -> Vec<usize> {
    let events = with_events(seen);
    let due = list(&seen["due"]).iter().enumerate();
    let due = due.filter(|(c, due)| !list(due).is_empty() || events.contains(c));
    due.map(|(c, _)| c).collect()
}

/// What the states say of each component beside its report, in the words of the run.
fn says(seen: &Map<String, Value>) -> Vec<Says> {
    let said = list(&seen["says"]).iter();
    said.map(|words| {
        let has = |word: &str| list(words).contains(&json!(word));
        Says {
            removed: has("removed"),
            active: has("active"),
            blocked: has("blocked"),
            paused: has("paused"),
            aborts: has("aborts"),
            stalled: has("stalled"),
            on_its_way: has("onItsWay"),
            excused: has("excused"),
            restart_waits: has("restartWaits"),
            was_starting: has("wasStarting"),
            was_paused: has("wasPaused"),
        }
    })
    .collect()
}

/// G5: the graph takes nothing more from a removed component whose `stop` has failed for good, so
/// it reports that one as stopped at once.
fn is_given_up(c: usize, seen: &Map<String, Value>) -> bool {
    let says = says(seen)[c];
    says.removed && says.stalled
}

/// The properties of a removal that the model has for this example graph.
fn of_a_removal(model: &str, graph: &str) -> Vec<JointCheck> {
    let start = format!("// check: {graph} invariant ");
    let model = text(&format!("../lib/spec/{model}.qnt"));
    let lines = model.lines().filter_map(|line| line.strip_prefix(&start));
    let holds = lines.filter_map(|line| Some(snake_case(line.split_once(" holds")?.0)));
    let holds: BTreeSet<String> = holds.collect();
    let all = OF_A_REMOVAL.iter().copied();
    all.filter(|(name, _)| holds.contains(*name)).collect()
}

/// The components that the model has in the graph. The code hears it at a crash (LG5).
fn in_graph(seen: &Map<String, Value>) -> BTreeSet<ComponentId> {
    let reports = list(&seen["reports"]).iter().enumerate();
    reports
        .filter(|(_, said)| said[0] != json!("NotInGraph"))
        .map(|(c, _)| ComponentId(c))
        .collect()
}

/// The graph that the runs of a file are of.
fn file(path: &Path) -> (Value, Result<Graph, GraphError>) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let file: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let graph = graph(&file["given"]);
    (file, graph)
}

/// G8: the example graph that the design refuses.
pub(crate) fn is_refused(path: &Path) {
    assert_eq!(file(path).1, Err(GraphError::Cycle));
}

/// What the run says now of each component. The number of an object does not matter here.
fn reports(seen: &Map<String, Value>, before: &[Report]) -> Vec<Report> {
    let said = list(&seen["reports"]).iter().zip(before).enumerate();
    said.map(|(c, (said, before))| Report {
        lifecycle: match said[0].as_str().expect("a state") {
            "NotInGraph" => Lifecycle::NotInGraph,
            "Running" => Lifecycle::Running,
            "Stopping" => Lifecycle::Stopping {
                abort: said[1] == json!(true)
                    || is_given_up(c, seen)
                    || before.lifecycle == (Lifecycle::Stopping { abort: true }),
            },
            _ => Lifecycle::AtRest,
        },
        object: (said[2] == json!(true)).then_some(Object {
            number: 0,
            keeps_data: false,
        }),
    })
    .collect()
}

/// Replays every run of a file. After every step each property of the model is
/// checked. A run does not say what the user asked for, so
/// `one_change_disturbs_only_what_reads_it` and
/// `only_a_request_of_the_user_ends_an_error` are checked by the random scripts
/// only. `unit_flow.qnt` has other properties, so of its runs only those of the
/// flow alone are checked.
pub(crate) fn replay<L: Joined>(path: &Path) -> Tally {
    let (file, graph) = file(path);
    let graph = graph.expect("an example graph of the model");
    let mut tally = Tally::default();
    for (run, steps) in list(&file["runs"]).iter().enumerate() {
        let nothing = Report {
            lifecycle: Lifecycle::NotInGraph,
            object: None,
        };
        let mut driver = Driver::<L> {
            given: &file["given"],
            user_has_switches: steps[0]["joint"].get("on").is_some(),
            code: L::graph_flow(graph.clone(), &file["given"]),
            tickets: Tickets::default(),
            objects: 0,
            reports: vec![nothing; place(&file["given"]["n"])],
            starts: 0,
            crashes: 0,
        };
        let mut watch = JointWatch::new(&driver.code, outside_of(&file["given"]));
        let mut properties = Vec::new();
        if driver.user_has_switches {
            let graph = file["graph"].as_str().expect("the name of the graph");
            properties.extend(L::PROPERTIES);
            properties.extend(of_a_removal(L::MODEL, graph));
        }
        let mut log = ModelLog::default();
        let (mut expected, mut joint, mut seen) = (Map::new(), Map::new(), Map::new());
        // The component whose steps `follow` are under way, whether the graph fails it, and the answer of the code.
        let mut follows: Option<(usize, bool, Due)> = None;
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
            let refused = |error: FlowError| check(vec![format!("the code refuses it: {error}")]);
            // The component that a step `follow` of the logged graph was for.
            let mut followed: Option<usize> = None;
            if at > 0 {
                watch.notes(&driver.code);
            }
            if name == "follow" {
                driver.says_who_leaves(&seen).unwrap_or_else(refused);
                let c = behind(&seen)[0];
                let events = &seen["events"][c];
                if events[0] == json!("finish") {
                    let report = driver.report(c, &seen);
                    let answer = driver.code.changed(ComponentId(c), report);
                    let off = driver.code.switch(ComponentId(c)) == Ok(Switch::Off);
                    if answer.is_err() || !off {
                        let now = "the code lets a paused component finish: replay the rest too";
                        check(vec![format!("{now}: {answer:?}")]);
                    }
                    *tally.situations.entry(FINISHES.to_string()).or_default() += 1;
                    break;
                }
                let flow = events[0].as_str().filter(|event| !event.is_empty());
                let begins_again = events[1] != json!("") || events[2] == json!("end");
                watch.cuts(&driver.code, c, flow.map(command), begins_again);
            }
            if matches!(name, "command" | "begin" | "tick") {
                *tally.situations.entry(name.to_string()).or_default() += 1;
            }
            match name {
                "init" | "state" => {}
                "follow" if L::LOGGED => {
                    let c = behind(&seen)[0];
                    followed = Some(c);
                    let events = seen["events"][c].clone();
                    let wanted = if events[2] == json!("fail") {
                        Followed::Fails
                    } else if with_events(&seen).contains(&c) {
                        Followed::OneStep
                    } else {
                        Followed::Everything
                    };
                    driver.starts += u64::from(events[2] == json!("end"));
                    let report = driver.report(c, &seen);
                    match driver.code.follow(ComponentId(c), report) {
                        Ok(followed) if followed == wanted => {}
                        answer => {
                            check(vec![format!("{wanted:?} is due, and the code: {answer:?}")])
                        }
                    }
                    tally.kinds.insert(format!("follow {events}"));
                    if events[1] == json!("erased") && step["set"].get("base").is_some() {
                        let what = "a removal takes records out of a buffer".to_string();
                        *tally.situations.entry(what).or_default() += 1;
                    }
                }
                "store" | "accept" | "crash" => {
                    let own = L::OWN.iter().find(|action| action.model_name() == name);
                    let action = *own.unwrap_or_else(|| panic!("the graph has no `{name}`"));
                    let pick = step["picks"].get("c").map_or(ComponentId(0), component);
                    L::own_joined(&mut driver.code, action, pick, &in_graph(&seen))
                        .unwrap_or_else(refused);
                    if action == Action::Crash {
                        log.at_a_crash(&mut tally.situations);
                        let events = list(&seen["events"]).iter().flat_map(list);
                        let due: BTreeSet<String> = events
                            .filter(|event| **event != json!(""))
                            .map(Value::to_string)
                            .collect();
                        for event in due {
                            let what = format!("a crash while {event} is due");
                            *tally.situations.entry(what).or_default() += 1;
                        }
                        if joint.get("errors").is_some_and(|c| !list(c).is_empty()) {
                            let what = "a crash after a failure for an error".to_string();
                            *tally.situations.entry(what).or_default() += 1;
                        }
                        driver.crashes += 1;
                        // No component has an object, and no `stop` is under way.
                        driver.reports.fill(nothing);
                    }
                    tally.kinds.insert(name.to_string());
                }
                "follow" => {
                    let c = behind(&seen)[0];
                    let events = seen["events"][c].clone();
                    let (_, mut fails, due) = match follows {
                        Some(follows) if follows.0 == c => follows,
                        _ => {
                            let report = driver.report(c, &seen);
                            let due = driver.code.changed(ComponentId(c), report);
                            (
                                c,
                                false,
                                due.unwrap_or_else(|e| {
                                    refused(e);
                                    Due::Nothing
                                }),
                            )
                        }
                    };
                    fails |= events[2] == json!("fail");
                    if events[2] == json!("end") {
                        driver.starts += 1;
                    }
                    tally.kinds.insert(format!("follow {events}"));
                    tally.kinds.insert(format!("{due:?}"));
                    follows = Some((c, fails, due));
                }
                "command" => {
                    let picks = &step["picks"];
                    let what: Command = command(picks["what"].as_str().expect("a command"));
                    driver
                        .code
                        .command(component(&picks["c"]), what)
                        .unwrap_or_else(refused);
                    tally.kinds.insert(format!("command {what:?}"));
                }
                _ => {
                    let action = DATA
                        .into_iter()
                        .find(|action| action.model_name() == name)
                        .unwrap_or_else(|| panic!("the code has no step `{name}`"));
                    let picks = &step["picks"];
                    let pick = if action == Action::Take {
                        &picks["k"]
                    } else {
                        &picks["c"]
                    };
                    let mut code = driver.code.clone();
                    match driver.data(&mut code, action, pick) {
                        Ok(ticket) => ticket.into_iter().for_each(|t| driver.tickets.add(t)),
                        Err(error) => refused(error),
                    }
                    driver.code = code;
                    tally.kinds.insert(name.to_string());
                }
            }
            tally.steps += usize::from(at > 0);
            let its_step = match name {
                "init" | "state" | "follow" => Step::Follow,
                _ => {
                    let picks = &step["picks"];
                    let connections = &watch.watch.shape.connections;
                    let pick = match picks.get("k") {
                        Some(k) => connections.iter().position(|other| *other == connection(k)),
                        None => Some(picks.get("c").map_or(0, place)),
                    };
                    let all = DATA.iter().chain(L::OWN).chain([&Action::Command]);
                    let action = all.copied().find(|action| action.model_name() == name);
                    Step::Of(action.expect("an action"), pick.expect("a connection"))
                }
            };
            match its_step {
                Step::Follow if name == "follow" => {
                    // What the model finds to do. The flow has done it already.
                    let events = &seen["events"][behind(&seen)[0]];
                    watch.around.erasures += u64::from(events[1] == json!("erased"));
                    watch.watch.ghost.used.starts += u64::from(events[2] == json!("end"));
                }
                Step::Of(Action::Crash, _) => watch.crashed(),
                Step::Of(Action::Command, c) => {
                    let what = step["picks"]["what"].as_str().expect("a command");
                    watch.commanded(c, command(what));
                }
                _ => {}
            }
            update(&mut expected, &step["set"]);
            update(&mut joint, &step["joint"]);
            log.update(step, &expected);
            // The last step of a run has no `seen`, so it is not known whether more of the same follows.
            let Some(changes) = step.get("seen") else {
                if follows.is_none() {
                    check(watch.watch.after(driver.code.flow(), its_step));
                    check(watch.broken(&driver.code, &[]));
                    check(driver.differences(&expected, &joint, &log, false));
                }
                break;
            };
            update(&mut seen, changes);
            let behind = behind(&seen);
            watch.says(says(&seen), &behind);
            if let Some((c, fails, due)) = follows {
                if behind.first() == Some(&c) {
                    continue;
                }
                follows = None;
                let wanted = if fails {
                    // The graph has failed it: that is its next state.
                    driver.report(c, &seen);
                    Due::FailForItsError
                } else if list(&seen["mayReturn"]).contains(&json!(c)) {
                    Due::StopMayReturn
                } else {
                    Due::Nothing
                };
                if due != wanted {
                    check(vec![format!(
                        "{wanted:?} is due for {c}, and the code says {due:?}"
                    )]);
                }
            }
            let in_step = behind.is_empty();
            check(driver.differences(&expected, &joint, &log, in_step));
            if name == "state" || name == "follow" {
                let reports = reports(&seen, &watch.around.reports);
                if reports != watch.around.reports {
                    watch.states(&driver.code, reports);
                }
            }
            watch.takes_a_step(its_step);
            check(watch.watch.after(driver.code.flow(), its_step));
            watch.around.in_step = in_step;
            let (mut behind, all_behind) = (with_events(&seen), behind);
            behind.retain(|c| seen["events"][*c][0] != json!("finish"));
            if driver.user_has_switches && watch.behind(&driver.code) != behind {
                let ours = watch.behind(&driver.code);
                check(vec![format!("`behind` is {behind:?}, and here {ours:?}")]);
            }
            check(watch.broken(&driver.code, &properties));
            if driver.user_has_switches {
                for reached in watch.reached(&driver.code, L::WITNESSES) {
                    *tally.situations.entry(reached).or_default() += 1;
                }
            }
            if name == "state" || name == "follow" {
                // The graph reports each change of a state. For these the flow has nothing to do, or
                // the model has done it with the step of another component: one step says of all of
                // them that they leave.
                for c in (0..driver.reports.len()).filter(|c| !all_behind.contains(c)) {
                    let report = driver.report(c, &seen);
                    driver
                        .code
                        .changed(ComponentId(c), report)
                        .map(|_| ())
                        .unwrap_or_else(refused);
                }
                check(driver.differences(&expected, &joint, &log, in_step));
            }
            if name == "state" {
                // The code hears of the others with the next step `follow`.
            } else if L::LOGGED && matches!(name, "store" | "accept" | "follow") {
                // The code knows of a component that is behind once it had its report, or did it itself.
                let code: Vec<usize> = driver.code.behind().map(|c| c.0).collect();
                let too_many = code.iter().any(|c| !behind.contains(c));
                if too_many || followed.is_some_and(|c| behind.contains(&c) != code.contains(&c)) {
                    check(vec![format!(
                        "the model has {behind:?} behind, the code {code:?}"
                    )]);
                }
            } else if name != "follow" {
                let code: Vec<usize> = driver.code.behind().map(|c| c.0).collect();
                if code != behind {
                    check(vec![format!(
                        "the model has {behind:?} behind, the code {code:?}"
                    )]);
                }
            }
            check(driver.differences_seen_when(&all_behind, &seen, &mut tally));
            if L::LOGGED && !in_step {
                check(driver.differences_of_follow(all_behind[0], &seen));
            }
        }
        tally.runs += 1;
    }
    assert!(tally.runs > 0, "{} has no runs", path.display());
    tally
}

impl<L: Kind> Driver<'_, L> {
    /// While the flow has not followed a component, the model takes no other
    /// step. The code knows of the components that a push put behind.
    fn differences_seen_when(
        &self,
        behind: &[usize],
        seen: &Map<String, Value>,
        tally: &mut Tally,
    ) -> Vec<String> {
        if behind.is_empty() || self.code.behind().next().is_some() {
            self.differences_seen(seen, tally)
        } else {
            Vec::new()
        }
    }

    /// LG1: the next step of the flow waits for the store exactly when the model's does.
    fn differences_of_follow(&mut self, c: usize, seen: &Map<String, Value>) -> Vec<String> {
        let (objects, reports) = (self.objects, self.reports.clone());
        let report = self.report(c, seen);
        (self.objects, self.reports) = (objects, reports);
        let answer = self.code.clone().follow(ComponentId(c), report);
        let waits = matches!(answer, Err(error) if error.waits_for_the_store());
        let may = seen["mayFollow"] == json!(true);
        if (may && answer.is_ok()) || (!may && waits) {
            return Vec::new();
        }
        vec![format!(
            "the model may follow {c}: {may}, the code: {answer:?}"
        )]
    }
}
