// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Random scripts of the flow with the states of the components, with fixed
//! seeds. After every step each property of `graph_flow.qnt` or
//! `graph_flow_logged.qnt` is checked.
//!
//! [`Host`] stands for the graph. It has only as much of `component_state.qnt`
//! as makes the reports that the flow can get: additions, objects, starts, stops
//! with a drain and without, failures with a retry, pauses, removals,
//! replacements and a crash. A reader of a component that left the graph stops,
//! and starts again when the component is back.
//!
//! P5: a change that removes, replaces or restarts a component says how it stops
//! components. Each of these events has the way in its name. With drain-then-stop
//! what leaves finishes from the senders to the readers. With stop ("at once") the
//! component and its readers stop in the same step. No script removes a
//! component that is paused, nor a sender of one: the code does not let a paused
//! component finish its work yet (G4).
//!
//! The flow follows a component step by step, and in a logged graph the store
//! and a crash come between two of these steps. Each time the script also
//! compares `changed` with the steps that it takes together.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use drasi_graph_flow::{
    Action, Change, Command, ComponentDefinition, ComponentId, Due, FlowError, Followed,
    GraphError, Lifecycle, Memory, Object, PortId, Report as Said, Start, Switch,
};

use crate::in_place::{after_the_change, removed_and_added};
use crate::joint_run::DATA;
use crate::logged_begins::Twin;
use crate::logged_run::{InMemory, Kind};
use crate::model_run::{Payload, NO_TICKET};
use crate::properties::{
    JointCheck, Says, LOGGED_WITH_STATES, LOGGED_WITNESSES_WITH_STATES, WITH_STATES,
    WITNESSES_WITH_STATES,
};
use crate::random_scripts::{
    allowed, campaign, drawn, drawn_graph, every_call, example_graph, guards, missing, modules,
    shortest, unless_wrong, Failure, Mood, Random, Report, Setup, LARGER,
};
use crate::store::GraphFlow;
use crate::watch::{sends, Counts, JointWatch, Step, COMMANDS};

/// What the graph, the user or the environment does with one component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Event {
    // The graph does these by itself.
    Build,
    Start,
    Returned,
    Dispose,
    Leave,
    // The user asks for these.
    Add,
    Stop,
    Abort,
    Request,
    Pause,
    Replace,
    ReplaceAtOnce,
    RestartAtOnce,
    Remove,
    RemoveAtOnce,
    /// A `stop` that has failed for good is tried again.
    Retry,
    // The environment does these.
    Fail,
    /// The `stop` of the component has failed for good.
    StopFails,
}

const EVENTS: [Event; 18] = [
    Event::Build,
    Event::Start,
    Event::Returned,
    Event::Dispose,
    Event::Leave,
    Event::Add,
    Event::Stop,
    Event::Abort,
    Event::Request,
    Event::Pause,
    Event::Replace,
    Event::ReplaceAtOnce,
    Event::RestartAtOnce,
    Event::Remove,
    Event::RemoveAtOnce,
    Event::Retry,
    Event::Fail,
    Event::StopFails,
];

impl Event {
    fn is_of_the_graph(self) -> bool {
        self <= Self::Leave
    }

    fn is_a_request(self) -> bool {
        self > Self::Add && self < Self::Fail
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Out,
    Pending,
    Idle,
    Running,
    Stopping { abort: bool },
}

#[derive(Clone, Copy, Debug)]
struct Component {
    state: State,
    object: Option<u64>,
    by_request: bool,
    paused: bool,
    /// It was Running when it was paused, and has not been started or stopped since.
    at_pause: bool,
    /// A change that says stop has stopped it, and its `stop` has not returned.
    aborts: bool,
    /// Its `stop` has failed for good.
    stalled: bool,
    /// It has failed, and is not Running again.
    failed: bool,
    /// The graph does not start it again by itself.
    for_good: bool,
    replacing: bool,
    leaving: bool,
    built: bool,
    retries: u64,
}

const OUT: Component = Component {
    state: State::Out,
    object: None,
    by_request: false,
    paused: false,
    at_pause: false,
    aborts: false,
    stalled: false,
    failed: false,
    for_good: false,
    replacing: false,
    leaving: false,
    built: false,
    retries: 0,
};

impl Component {
    /// The model's `isPresent`.
    fn is_present(&self) -> bool {
        self.state != State::Out && !self.leaving
    }

    /// The model's `isActive`.
    fn is_active(&self) -> bool {
        self.state == State::Running || self.at_pause
    }

    /// Its `stop` lets it finish its work.
    fn drains(&self) -> bool {
        self.state == State::Stopping { abort: false } && !self.stalled
    }

    /// P5: the model's `finishesItsWork`.
    fn finishes_its_work(&self) -> bool {
        self.leaving && (self.is_active() || self.drains())
    }

    fn stop(&mut self, abort: bool) {
        if self.is_active() {
            self.state = State::Stopping { abort };
            self.at_pause = false;
        }
    }

    /// A change that says stop.
    fn stop_at_once(&mut self) {
        self.aborts |= self.is_active();
        self.stop(true);
    }
}

/// The graph around the flow.
#[derive(Clone, Debug)]
struct Host {
    all: Vec<Component>,
    senders: Vec<Vec<usize>>,
    objects: u64,
}

impl Host {
    fn senders(&self, c: usize) -> impl Iterator<Item = &Component> {
        self.senders[c].iter().map(|d| &self.all[*d])
    }

    fn readers(&self, c: usize) -> impl Iterator<Item = usize> + '_ {
        let all = 0..self.all.len();
        all.filter(move |r| self.senders[*r].contains(&c))
    }

    /// Whether this is so of a component after this one.
    fn any_after(&self, c: usize, test: &dyn Fn(usize) -> bool) -> bool {
        self.readers(c).any(|r| test(r) || self.any_after(r, test))
    }

    fn any_before(&self, c: usize, test: &dyn Fn(usize) -> bool) -> bool {
        let mut senders = self.senders[c].iter();
        senders.any(|d| test(*d) || self.any_before(*d, test))
    }

    /// P5: the model's `worksForARemoval`.
    fn works_for_a_removal(&self, c: usize) -> bool {
        let x = self.all[c];
        x.finishes_its_work()
            || ((x.is_active() || x.drains()) && self.senders(c).any(|d| !d.is_present()))
            || (x.drains() && self.senders(c).any(|d| d.object.is_none()))
    }

    /// P5: a complete restart and the addition of this component wait.
    fn is_before_a_removal(&self, c: usize) -> bool {
        self.any_after(c, &|d| self.works_for_a_removal(d))
    }

    /// P5: an update of this component waits.
    fn waits_for_a_removal(&self, c: usize) -> bool {
        self.works_for_a_removal(c) || self.is_before_a_removal(c)
    }

    /// P5: the model's `isOnItsWay`.
    fn is_on_its_way(&self, c: usize) -> bool {
        let x = self.all[c];
        let goes_on = match x.state {
            State::Idle => !x.at_pause,
            State::Stopping { .. } => !x.stalled,
            _ => false,
        };
        let held = x.by_request || x.failed || x.for_good || x.replacing || x.leaving;
        goes_on && !held && self.senders(c).all(Component::is_present)
    }

    fn waits_for_one_on_its_way(&self, c: usize) -> bool {
        self.any_before(c, &|d| self.is_on_its_way(d))
    }

    /// P5: it is the turn of the component to finish its work. The model's `isItsTurn`.
    fn is_its_turn(&self, c: usize) -> bool {
        let x = self.all[c];
        x.is_active()
            && (x.leaving || self.senders(c).any(|d| !d.is_present()))
            && !self.senders(c).any(Component::finishes_its_work)
            && !self.waits_for_one_on_its_way(c)
    }

    fn can(&self, event: Event, c: usize, switch: Switch) -> bool {
        let x = self.all[c];
        let its_senders = || self.senders(c).all(Component::is_present);
        let stays = x.is_present();
        match event {
            Event::Build => {
                let waits = x.leaving || self.is_before_a_removal(c);
                x.state == State::Pending && !waits && its_senders()
            }
            Event::Start => {
                let waits = x.by_request || x.paused || x.for_good || x.replacing;
                x.state == State::Idle && stays && !waits && its_senders()
            }
            Event::Returned => {
                let stops = matches!(x.state, State::Stopping { .. });
                stops && !x.stalled && switch == Switch::Off
            }
            // P5: what is removed stays as long as a component that works reads from it.
            Event::Dispose => {
                let is_read = || self.readers(c).any(|r| self.works_for_a_removal(r));
                x.state == State::Idle && (x.replacing || (x.leaving && !is_read()))
            }
            Event::Leave => x.state == State::Pending && x.leaving,
            Event::Add => x.state == State::Out && !self.is_before_a_removal(c),
            Event::Stop | Event::Abort => stays && !x.by_request,
            Event::Request => stays && (x.by_request || x.paused || x.for_good),
            Event::Pause => {
                x.state == State::Running && stays && !self.waits_for_a_removal(c) && its_senders()
            }
            Event::Replace | Event::ReplaceAtOnce => {
                let waits = x.replacing || self.waits_for_a_removal(c);
                stays && x.object.is_some() && !waits
            }
            Event::RestartAtOnce => {
                x.state == State::Running && stays && !self.waits_for_a_removal(c)
            }
            Event::Remove | Event::RemoveAtOnce => {
                let is_paused = |r: usize| self.all[r].at_pause;
                stays && !x.at_pause && !self.readers(c).any(is_paused)
            }
            Event::Retry => x.stalled,
            Event::Fail => {
                let stops = State::Stopping { abort: false };
                (x.state == State::Running || x.state == stops) && !x.stalled
            }
            Event::StopFails => matches!(x.state, State::Stopping { .. }) && !x.stalled,
        }
    }

    fn take(&mut self, event: Event, c: usize) {
        self.takes(event, c);
        // P5: the graph stops each component whose turn it is.
        for c in 0..self.all.len() {
            if self.is_its_turn(c) {
                self.all[c].stop(false);
            }
        }
    }

    fn takes(&mut self, event: Event, c: usize) {
        let x = &mut self.all[c];
        match event {
            Event::Build => {
                self.objects += 1;
                x.object = Some(self.objects);
                x.built = true;
                x.state = State::Idle;
            }
            Event::Start => {
                x.state = State::Running;
                x.at_pause = false;
                x.failed = false;
            }
            Event::Returned => {
                x.state = State::Idle;
                x.aborts = false;
            }
            Event::Dispose => {
                x.state = State::Pending;
                x.object = None;
                x.at_pause = false;
                x.replacing = false;
            }
            Event::Leave => *x = OUT,
            Event::Add => {
                *x = Component {
                    state: State::Pending,
                    ..OUT
                }
            }
            Event::Stop | Event::Abort => {
                x.by_request = true;
                x.stop(event == Event::Abort);
            }
            Event::Request => {
                *x = Component {
                    by_request: false,
                    paused: false,
                    for_good: false,
                    retries: 0,
                    ..*x
                };
            }
            Event::Pause => {
                x.state = State::Idle;
                x.paused = true;
                x.at_pause = true;
            }
            Event::Replace => {
                x.replacing = true;
                x.stop(false);
            }
            Event::ReplaceAtOnce => {
                x.replacing = true;
                x.stop_at_once();
            }
            Event::RestartAtOnce => x.stop_at_once(),
            Event::Remove => x.leaving = true,
            Event::RemoveAtOnce => {
                x.leaving = true;
                x.stop_at_once();
                for r in self.readers(c).collect::<Vec<_>>() {
                    self.all[r].stop_at_once();
                }
            }
            Event::Retry => x.stalled = false,
            Event::StopFails => x.stalled = true,
            Event::Fail => {
                x.state = State::Stopping { abort: true };
                x.failed = true;
                x.retries += 1;
                x.for_good |= x.retries > 2;
            }
        }
    }

    /// G9: the graph fails a component that is in error.
    fn fail_for_its_error(&mut self, c: usize) {
        let x = &mut self.all[c];
        x.state = State::Stopping { abort: true };
        x.failed = true;
        x.for_good = true;
    }

    /// LG4, LG5.
    fn crash(&mut self) {
        for x in self.all.iter_mut().filter(|x| x.state != State::Out) {
            *x = Component {
                state: State::Pending,
                object: None,
                at_pause: false,
                aborts: false,
                stalled: false,
                failed: false,
                for_good: false,
                replacing: false,
                ..*x
            };
        }
    }

    /// What the states say of each component beside its report. `before` is the state before the
    /// last step of a state.
    fn says(&self, before: &[Component]) -> Vec<Says> {
        let all = self.all.iter().zip(before).enumerate();
        all.map(|(c, (x, before))| {
            let held = x.at_pause || x.failed || x.leaving || x.replacing;
            let given_up = x.leaving && x.stalled;
            Says {
                removed: x.leaving,
                active: x.is_active(),
                blocked: x.state == State::Idle
                    && !held
                    && !self.senders(c).all(Component::is_present),
                paused: x.at_pause,
                aborts: x.aborts,
                stalled: x.stalled,
                on_its_way: self.is_on_its_way(c) || self.waits_for_one_on_its_way(c),
                excused: x.failed || given_up || x.aborts || x.by_request,
                restart_waits: self.is_before_a_removal(c),
                was_starting: before.state == State::Idle && !before.at_pause,
                was_paused: before.at_pause,
            }
        })
        .collect()
    }

    /// P5: the components whose removal has begun.
    fn leaving(&self) -> Vec<ComponentId> {
        let all = self.all.iter().enumerate();
        let leaving = all.filter(|(_, x)| x.leaving);
        leaving.map(|(c, _)| ComponentId(c)).collect()
    }

    /// The components that the definition has.
    fn in_graph(&self) -> BTreeSet<ComponentId> {
        let all = self.all.iter().enumerate();
        let inside = all.filter(|(_, x)| x.state != State::Out);
        inside.map(|(c, _)| ComponentId(c)).collect()
    }

    fn reports(&self) -> Vec<Said> {
        let said = |x: &Component| Said {
            lifecycle: match x.state {
                State::Out => Lifecycle::NotInGraph,
                State::Pending | State::Idle => Lifecycle::AtRest,
                State::Running => Lifecycle::Running,
                // G5: nothing more is taken from a removed component whose `stop` has failed for good.
                State::Stopping { abort } => Lifecycle::Stopping {
                    abort: abort || (x.leaving && x.stalled),
                },
            },
            object: x.object.map(|number| Object {
                number,
                keeps_data: false,
            }),
        };
        self.all.iter().map(said).collect()
    }
}

/// One line of a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    State(Event, usize),
    /// The flow follows the component by one step.
    Follow(usize),
    /// The component gets a definition that the seed draws, in its place (no model has it).
    Change(usize, u64),
    Call(Action, usize, usize),
    More(u64),
    Rest(u64),
}

/// What the two graphs differ in for a script.
pub(crate) trait Joined: Kind {
    const MODEL: &'static str;
    const PROPERTIES: &'static [JointCheck];
    const WITNESSES: &'static [JointCheck];

    /// Scripts for what is seldom in the random ones: an example graph and its lines.
    fn directed() -> Vec<(&'static str, Vec<Line>)>;

    /// Whether the flow after a change in place is the one after a removal and an addition.
    fn is_as_added(before: &GraphFlow<Payload, Self>, c: ComponentId, change: &Change) -> bool;
}

/// All components are in the graph, and the first changes have gone through it.
fn at_work(n: usize) -> Vec<Line> {
    let mut lines: Vec<Line> = (0..n).map(|c| Line::State(Event::Add, c)).collect();
    lines.extend([Line::More(2), Line::Rest(1)]);
    lines
}

/// The user sets the switch of component 1.
fn command(command: Command) -> Line {
    let with = COMMANDS.iter().position(|other| *other == command);
    Line::Call(Action::Command, 1, with.expect("a command"))
}

/// F2: component 1 drains with a record to process, and the user stops it. Later it goes on.
/// `after` comes after each step that a logged graph puts on the line of writes.
fn a_stop_in_a_drain(after: &[Line]) -> Vec<Line> {
    let mut lines = at_work(2);
    lines.extend([Line::More(1), Line::Call(Action::Create, 0, 0)]);
    for of_the_user in [Command::Drain, Command::Stop] {
        lines.extend(after);
        lines.push(command(of_the_user));
    }
    lines.extend([Line::Rest(3), command(Command::Start), Line::Rest(4)]);
    lines
}

/// P5, G5: a component has still something to do when it is removed or restarted. In the graph
/// 0 sends to 1 and to 2, and 1 sends to 2. `after` is as above.
fn changes_at_work(after: &[Line]) -> Vec<Vec<Line>> {
    let call = |action, at| Line::Call(action, at, 0);
    let state = Line::State;
    let [from_0_to_1, from_0_to_2, from_1_to_2] = [0, 1, 2].map(|k| call(Action::Take, k));
    let sends = call(Action::Create, 0);
    let finishes = |c| {
        [
            state(Event::Remove, c),
            Line::Follow(c),
            call(Action::FinishDrain, c),
        ]
    };
    // 2 has processed the record, and 1 has not.
    let one_record = [sends, from_0_to_2, call(Action::Process, 2)];
    let drains = [state(Event::Remove, 1), Line::Follow(1)];
    let scripts = [
        // 1 has ceased, and 2 goes on with what 0 sends after that.
        [&finishes(1)[..], &[sends, from_0_to_2]].concat(),
        // 0 has ceased, and 2 goes on with what 1 sends after that.
        [
            &one_record[..],
            &[from_0_to_1],
            &finishes(0),
            &[call(Action::Process, 1), from_1_to_2],
        ]
        .concat(),
        // 2 gets what 1 sends while it finishes.
        [
            &one_record[..],
            &drains,
            &[from_0_to_1, call(Action::Process, 1), from_1_to_2],
        ]
        .concat(),
        // The `stop` of 1 fails for good before it has finished.
        [
            &[sends][..],
            &drains,
            &[state(Event::StopFails, 1), Line::Follow(1)],
        ]
        .concat(),
        vec![
            sends,
            state(Event::RemoveAtOnce, 1),
            Line::Follow(1),
            Line::Follow(2),
        ],
        // 2 does not get what 1 had sent.
        vec![
            sends,
            from_0_to_1,
            call(Action::Process, 1),
            state(Event::RemoveAtOnce, 1),
            Line::Follow(1),
            Line::Follow(2),
            state(Event::Returned, 1),
            state(Event::Returned, 2),
            state(Event::Dispose, 1),
            Line::Follow(1),
            state(Event::Leave, 1),
            Line::Follow(1),
        ],
        // G3: the user has switched 1 off.
        vec![sends, command(Command::Stop), state(Event::Remove, 1)],
        vec![
            sends,
            state(Event::RestartAtOnce, 1),
            Line::Follow(1),
            state(Event::Returned, 1),
            state(Event::Start, 1),
        ],
        // The same, and the user switches it off meanwhile.
        vec![
            sends,
            state(Event::RestartAtOnce, 1),
            Line::Follow(1),
            command(Command::Stop),
            state(Event::Returned, 1),
            state(Event::Start, 1),
        ],
    ];
    let whole = scripts.into_iter().map(|script| {
        let mut lines = at_work(3);
        lines.push(Line::More(2));
        for line in script {
            lines.push(line);
            lines.extend(after);
        }
        lines.push(Line::Rest(3));
        lines
    });
    whole.collect()
}

impl Joined for Memory {
    const MODEL: &'static str = "graph_flow";
    const PROPERTIES: &'static [JointCheck] = WITH_STATES;
    const WITNESSES: &'static [JointCheck] = WITNESSES_WITH_STATES;

    fn is_as_added(before: &GraphFlow<Payload>, c: ComponentId, change: &Change) -> bool {
        after_the_change(before, c, change) == removed_and_added(before, c, change)
    }

    fn directed() -> Vec<(&'static str, Vec<Line>)> {
        // One of the two senders of the join gets a new object.
        let mut replaced = at_work(4);
        replaced.extend([Line::State(Event::Replace, 1), Line::Rest(2)]);
        // S7: the source stops, both senders of the join wait for it, and the join for them.
        let mut stopped = at_work(4);
        stopped.extend([Line::State(Event::Stop, 0), Line::Rest(2)]);
        // P5: `big-orders` has still a record of `orders`, and its `stop` is tried again when
        // `orders` is in the graph again and has no object yet.
        let mut retried = at_work(2);
        retried.extend([
            Line::More(1),
            Line::Call(Action::Create, 0, 0),
            Line::State(Event::Remove, 0),
            Line::Follow(0),
            Line::State(Event::Returned, 0),
            Line::Follow(1),
            Line::State(Event::StopFails, 1),
            Line::State(Event::Dispose, 0),
            Line::Follow(0),
            Line::State(Event::Leave, 0),
            Line::State(Event::Add, 0),
            Line::State(Event::Retry, 1),
            Line::Rest(3),
        ]);
        // G5: 0 is removed, and 1 has finished for that before 2 has. 3 reads both, and goes on
        // with what 2 sends.
        let call = |action, at| Line::Call(action, at, 0);
        let mut beside = at_work(4);
        beside.extend([
            // In its first step 2 sends nothing.
            Line::More(1),
            Line::Rest(2),
            Line::More(1),
            call(Action::Create, 0),
            Line::State(Event::Remove, 0),
            Line::Follow(0),
            call(Action::FinishDrain, 0),
            Line::State(Event::Returned, 0),
            Line::Follow(1),
            Line::Follow(2),
            call(Action::Take, 0),
            call(Action::Process, 1),
            call(Action::FinishDrain, 1),
            call(Action::Take, 1),
            call(Action::Process, 2),
            call(Action::Take, 2),
            call(Action::Process, 3),
            call(Action::Take, 3),
            Line::Rest(3),
        ]);
        let mut all = vec![
            ("graph_flow_diamond", replaced),
            ("graph_flow_diamond", stopped),
            ("graph_flow_drain_stop", a_stop_in_a_drain(&[])),
            ("graph_flow_remove_retry", retried),
            ("graph_flow_diamond_remove_together", beside),
        ];
        let changes = changes_at_work(&[]).into_iter();
        all.extend(changes.map(|lines| ("graph_flow_short_cut", lines)));
        all
    }
}

impl Joined for InMemory<Payload> {
    const MODEL: &'static str = "graph_flow_logged";
    const PROPERTIES: &'static [JointCheck] = LOGGED_WITH_STATES;
    const WITNESSES: &'static [JointCheck] = LOGGED_WITNESSES_WITH_STATES;

    fn is_as_added(_: &GraphFlow<Payload, Self>, _: ComponentId, _: &Change) -> bool {
        unreachable!("a logged graph refuses the change")
    }

    fn directed() -> Vec<(&'static str, Vec<Line>)> {
        // LG2: the new object goes on, and no process ended.
        let mut replaced = at_work(3);
        replaced.extend([Line::State(Event::Replace, 1), Line::Rest(2)]);
        // LG4: the process ends before the store has the beginning of any component.
        let mut early = vec![
            Line::State(Event::Add, 0),
            Line::State(Event::Build, 0),
            Line::Follow(0),
            Line::Call(Action::Crash, 0, 0),
        ];
        early.extend(at_work(3));
        let store = [Line::Call(Action::Store, 0, 0)];
        // P5, LG4: the process ends while 1 finishes its work for its removal.
        let mut finishing = at_work(3);
        finishing.extend([
            Line::More(1),
            Line::Call(Action::Create, 0, 0),
            store[0],
            Line::State(Event::Remove, 1),
            Line::Follow(1),
            store[0],
            Line::Call(Action::Crash, 0, 0),
            Line::Rest(3),
        ]);
        let mut all = vec![
            ("graph_flow_logged_chain", replaced),
            ("graph_flow_logged_chain", early),
            ("graph_flow_logged_drain_stop", a_stop_in_a_drain(&store)),
            ("graph_flow_logged_short_cut", finishing),
        ];
        let changes = changes_at_work(&store).into_iter();
        all.extend(changes.map(|lines| ("graph_flow_logged_short_cut", lines)));
        all
    }
}

struct Runner<L> {
    code: GraphFlow<Payload, L>,
    /// The flow of a new process, which began with what the store had at the last crash.
    twin: Option<Twin<GraphFlow<Payload, L>>>,
    watch: JointWatch,
    host: Host,
    /// The components as they were before the last step of a state.
    before: Vec<Component>,
    /// The components that the flow was asked to follow since the graph changed them.
    told: BTreeSet<usize>,
    guards: bool,
    steps: u64,
    counts: Counts,
}

const SIZES: [usize; 4] = [1, 2, 3, 6];

/// F2: the user stops a component that is Running and drains.
const CUT: &str = "a stop ends a drain";

/// The graph gave a component another definition between two objects.
const CHANGED: &str = "a component changes in place";

/// The same, while a reader of it runs.
const CHANGED_UNDER_A_READER: &str = "a component changes in place under a reader that runs";

impl<L: Joined> Runner<L> {
    fn new(setup: &Setup) -> Self {
        let code = L::graph_flow(setup.graph.clone(), &setup.logged());
        let mut watch = JointWatch::new(&code, setup.outside.clone());
        watch.around.requests = Some(0);
        let host = Host {
            all: vec![OUT; watch.watch.shape.n],
            senders: watch.watch.shape.senders.clone(),
            objects: 0,
        };
        Self {
            code,
            twin: None,
            watch,
            before: host.all.clone(),
            host,
            told: BTreeSet::new(),
            guards: guards(),
            steps: 0,
            counts: Counts::default(),
        }
    }

    fn actions() -> Vec<Action> {
        let mut all = DATA.to_vec();
        all.extend([Action::Command, Action::Resize]);
        all.extend(L::OWN);
        all
    }

    /// Whether the models allow the call now. `resize` is where the sender can push (S8).
    fn allowed(&self, (action, at, with): (Action, usize, usize)) -> bool {
        let watch = &self.watch.watch;
        let (v, disk, around) = (watch.view(), watch.disk(), &self.watch.around);
        let of_disk = matches!(action, Action::Store | Action::Accept | Action::Crash);
        if !of_disk && !around.in_step {
            return false;
        }
        // G10: a component that waits for the object of a sender does not take its place.
        let takes_its_place = matches!(action, Action::Begin | Action::FinishLoad);
        if takes_its_place && self.watch.look(&self.code, |j| j.waits_for_an_object(at)) {
            return false;
        }
        match action {
            Action::Command => {
                let on = around.on[at];
                let changes = match COMMANDS[with] {
                    Command::Start => !on,
                    // F2: a stop is valid while a drain runs too.
                    Command::Stop => on || v.c(at).switch == Switch::Draining,
                    Command::Drain => on,
                };
                let runs = around.reports[at].lifecycle == Lifecycle::Running;
                around.reports[at].lifecycle != Lifecycle::NotInGraph
                    && changes
                    && (!runs || disk.is_none_or(|disk| disk.has_room()))
            }
            Action::Resize => {
                v.normal(v.s.ports[at].component.0) && allowed(&v, disk, action, at, with)
            }
            _ => allowed(&v, disk, action, at, with),
        }
    }

    fn act(
        &self,
        code: &mut GraphFlow<Payload, L>,
        (action, at, with): (Action, usize, usize),
    ) -> Result<(), FlowError> {
        let watch = &self.watch.watch;
        let c = ComponentId(at);
        let sent = |code: &GraphFlow<Payload, L>| sends(code.flow(), &watch.outside, at);
        match action {
            Action::Create => {
                let number = code.flow().world().components[at].made + 1;
                let sent = sent(code);
                code.create(c, watch.outside.time(at, number), sent)
            }
            Action::Take => code.take(watch.shape.connections[at]).map(|_| ()),
            Action::Process => match code.flow().next_record(c).map(|next| next.ticket) {
                Some(ticket) => {
                    let sent = sent(code);
                    code.process(ticket, sent)
                }
                None => Err(NO_TICKET),
            },
            Action::Hold => code.hold(c),
            Action::Begin => code.begin(c),
            Action::OpenStreams => code.open_streams(c),
            Action::FinishLoad => code.finish_load(c),
            Action::Restart => code.restart(c),
            Action::FinishDrain => code.finish_drain(c),
            Action::Tick => code.tick(),
            Action::Command => code.command(c, COMMANDS[with]),
            Action::Resize => {
                let size = std::num::NonZeroUsize::new(with).expect("a size that is not zero");
                code.resize(watch.shape.ports[at], size)
            }
            _ => L::own_joined(code, action, c, &self.host.in_graph()),
        }
    }

    /// F2: the call is a stop of the user for a component that is Running and drains.
    fn ends_a_drain(&self, call: (Action, usize, usize)) -> bool {
        let (action, at, with) = call;
        action == Action::Command
            && COMMANDS[with] == Command::Stop
            && self.watch.around.reports[at].lifecycle == Lifecycle::Running
            && self.switch(at) == Switch::Draining
    }

    fn switch(&self, c: usize) -> Switch {
        self.code.flow().world().components[c].switch
    }

    /// Everything that must hold after a step.
    fn check(&mut self) -> Result<(), Failure> {
        self.steps += 1;
        let behind = self.watch.behind(&self.code);
        self.watch.says(self.host.says(&self.before), &behind);
        let around = &mut self.watch.around;
        around.in_step = behind.is_empty();
        let of_the_graph = |event: &Event| event.is_of_the_graph();
        let host = &self.host;
        let components = &self.code.flow().world().components;
        let own = |c: usize| {
            let mut own = EVENTS.iter().filter(|event| of_the_graph(event));
            own.any(|event| host.can(*event, c, components[c].switch))
        };
        around.settled = Some(!(0..host.all.len()).any(own));
        for (c, x) in host.all.iter().enumerate() {
            let stops = matches!(x.state, State::Stopping { .. });
            around.by_request[c] = x.by_request && !stops;
            around.failed[c] = x.failed && !stops;
            around.built[c] = x.built;
            around.retries[c] = x.retries;
        }
        // The flow names what it has to follow, as far as it was told.
        let mut wrong = Vec::new();
        let code: BTreeSet<usize> = self.code.behind().map(|c| c.0).collect();
        let more = code.iter().any(|c| !behind.contains(c));
        let mut told = behind.iter().filter(|c| self.told.contains(c));
        if more || told.any(|c| !code.contains(c)) {
            wrong.push(format!(
                "the model has {behind:?} behind, the flow {code:?}"
            ));
        }
        for c in 0..self.host.all.len() {
            let stops = matches!(self.host.all[c].state, State::Stopping { .. });
            let told = !behind.contains(&c);
            let may = self.code.stop_may_return(ComponentId(c));
            if told && may != Ok(stops && self.switch(c) == Switch::Off) {
                wrong.push(format!("the `stop` of {c} may return: {may:?}"));
            }
        }
        wrong.extend(self.watch.broken(&self.code, L::PROPERTIES));
        if !wrong.is_empty() {
            return Err(wrong);
        }
        for reached in self.watch.reached(&self.code, L::WITNESSES) {
            self.counts.add(reached, 1);
        }
        Ok(())
    }

    fn state(&mut self, event: Event, c: usize) -> Result<(), Failure> {
        if !self.watch.around.in_step || !self.host.can(event, c, self.switch(c)) {
            return Ok(());
        }
        self.watch.notes(&self.code);
        self.before.clone_from(&self.host.all);
        self.host.take(event, c);
        self.counts.add(format!("state {event:?}"), 1);
        let around = &mut self.watch.around;
        *around.requests.get_or_insert(0) += u64::from(event.is_a_request());
        around.faults += u64::from(event >= Event::Fail);
        if self.host.all[c].leaving && !self.before[c].leaving {
            self.leaves(ComponentId(c))?;
        }
        let old = self.watch.around.reports.clone();
        self.watch.states(&self.code, self.host.reports());
        self.told.clear();
        // The graph also reports what the flow has nothing to do for.
        let behind = self.watch.behind(&self.code);
        for (c, said) in self.host.reports().into_iter().enumerate() {
            if said != old[c] && !behind.contains(&c) {
                self.leaves_before_it_begins(ComponentId(c), said);
                let answer = self.code.changed(ComponentId(c), said);
                if let Some(twin) = &mut self.twin {
                    let same = twin.changes(&self.code, ComponentId(c), said, &answer);
                    same.map_err(|wrong| vec![wrong])?;
                }
                if !matches!(answer, Ok(Due::Nothing | Due::StopMayReturn)) {
                    return Err(vec![format!("a report with nothing to do: {answer:?}")]);
                }
            }
        }
        self.after(Step::Follow)
    }

    /// P5: the graph says that it has begun to remove the component, before it stops it.
    fn leaves(&mut self, c: ComponentId) -> Result<(), Failure> {
        let answer = self.code.leaves(c);
        if let Some(twin) = &mut self.twin {
            twin.leaves(c);
        }
        answer.map_err(|error| vec![format!("a removal is refused: {error}")])
    }

    /// A definition for the component that has most of its OUT ports still, in another order.
    fn drawn_change(&self, c: usize, seed: u64) -> Change {
        let mut random = Random::new(seed);
        let graph = self.code.flow().graph();
        let all: Vec<PortId> = graph.ports().filter(|p| p.component.0 != c).collect();
        let had = self.watch.watch.shape.outputs[c].len();
        let mut ports: Vec<Option<usize>> = (0..had).map(Some).collect();
        ports.retain(|_| random.percent(90));
        ports.extend((0..random.below(3)).map(|_| None));
        for at in (1..ports.len()).rev() {
            ports.swap(at, random.below(at + 1));
        }
        let start = random.one_of(&[Start::Empty, Start::FromInputs, Start::FromProvider]);
        let inputs = all.into_iter().filter(|_| random.percent(35)).collect();
        let mut size = |n: usize| NonZeroUsize::new(1 + random.below(n)).expect("a size");
        let definition = ComponentDefinition {
            start,
            switched_on: self.watch.around.on[c],
            grows_before_push: false,
            window: size(3).get() as u64 - 1,
            read_ahead: size(3),
            ports: ports.iter().map(|_| size(4)).collect(),
        };
        let stay = ports.iter().enumerate();
        Change {
            definition,
            ports_that_stay: stay.filter_map(|(is, was)| Some(((*was)?, is))).collect(),
            inputs,
        }
    }

    /// A line that changes one of the components that have no object, now and then.
    fn a_change(&self, random: &mut Random) -> Option<Line> {
        if L::LOGGED || !self.watch.around.in_step {
            return None;
        }
        let all = self.host.all.iter().enumerate();
        let free = all.filter(|(_, x)| x.object.is_none() && x.built && !x.leaving);
        let free: Vec<usize> = free.map(|(c, _)| c).collect();
        if free.is_empty() || !random.percent(15) {
            return None;
        }
        Some(Line::Change(
            random.one_of(&free),
            random.below(1 << 30) as u64,
        ))
    }

    /// The graph changes the component between two objects.
    fn change(&mut self, c: usize, seed: u64) -> Result<(), Failure> {
        let x = self.host.all[c];
        if L::LOGGED || !self.watch.around.in_step || x.object.is_some() || x.leaving {
            return Ok(());
        }
        let (id, change) = (ComponentId(c), self.drawn_change(c, seed));
        let stay: BTreeMap<usize, usize> = change.ports_that_stay.clone();
        let mut code = self.code.clone();
        if let Err(error) = code.change_component(id, change.clone()) {
            let why = match error {
                GraphError::Cycle => "Cycle",
                GraphError::ReaderHasAnObject(_) => "ReaderHasAnObject",
                other => return Err(vec![format!("the change is refused: {other}")]),
            };
            self.counts.add(format!("refused change: {why}"), 1);
            return if code == self.code {
                Ok(())
            } else {
                Err(vec!["a refused change changes the flow".to_string()])
            };
        }
        let readers = self.host.senders.iter().zip(&self.host.all);
        let readers = readers.filter(|(senders, _)| senders.contains(&c));
        let readers: Vec<Component> = readers.map(|(_, x)| *x).collect();
        if readers.iter().all(|x| x.object.is_none()) {
            if !L::is_as_added(&self.code, id, &change) {
                return Err(vec![
                    "a change in place is not a removal and an addition".to_string()
                ]);
            }
            self.counts.add("a change in place as a removal", 1);
        }
        self.counts.add(CHANGED, 1);
        if readers.iter().any(|x| x.state == State::Running) {
            self.counts.add(CHANGED_UNDER_A_READER, 1);
        }
        self.watch.notes(&self.code);
        self.code = code;
        self.watch
            .watch
            .changed_in_place(self.code.flow(), c, &stay);
        self.watch.around.cut = vec![None; self.watch.watch.shape.connections.len()];
        self.watch.around.owed.clear();
        self.watch.around.owed_all.clear();
        self.host.senders = self.watch.watch.shape.senders.clone();
        self.check()
    }

    fn after(&mut self, step: Step) -> Result<(), Failure> {
        let wrong = self.watch.watch.after(self.code.flow(), step);
        if wrong.is_empty() {
            self.check()
        } else {
            Err(wrong)
        }
    }

    /// `changed` does what the steps `follow` do together.
    fn changed_is_the_same(&self, c: ComponentId, said: Said) -> bool {
        let (mut together, mut single) = (self.code.clone(), self.code.clone());
        let answer = together.changed(c, said);
        let (mut said, mut fails) = (said, false);
        let steps = loop {
            match single.follow(c, said) {
                Ok(Followed::Everything) => break Ok(()),
                Ok(Followed::OneStep) => {}
                Ok(Followed::Fails) => {
                    fails = true;
                    said.lifecycle = Lifecycle::Stopping { abort: true };
                }
                Err(error) => break Err(error),
            }
        };
        let due = match steps {
            _ if fails => Ok(Due::FailForItsError),
            Ok(()) if single.stop_may_return(c) == Ok(true) => Ok(Due::StopMayReturn),
            Ok(()) => Ok(Due::Nothing),
            Err(error) => Err(error),
        };
        answer == due && together == single
    }

    fn follow(&mut self, c: usize) -> Result<(), Failure> {
        let events = self.watch.look(&self.code, |j| {
            (
                j.flow_event(c),
                j.object_event(c),
                j.error_event(c),
                j.keeps(c),
            )
        });
        let (flow, object, error, keeps) = events;
        if flow.is_none() && object.is_none() && error.is_none() {
            return Ok(());
        }
        let said = self.watch.around.reports[c];
        if !self.changed_is_the_same(ComponentId(c), said) {
            return Err(vec!["`changed` is not its steps `follow`".to_string()]);
        }
        let logs = flow.is_some()
            || error == Some("end")
            || object == Some("erased")
            || (object == Some("new") && !keeps);
        let room = self.watch.watch.disk().is_none_or(|disk| disk.has_room());
        let before = self.code.clone();
        let mut watch = self.watch.clone();
        watch.notes(&self.code);
        // Its error ends with a start, also where the user has its switch off.
        let begins_again = object.is_some() || error == Some("end");
        watch.cuts(&self.code, c, flow, begins_again);
        watch.follows(&self.code, c);
        self.told.insert(c);
        let name = format!("follow {flow:?} {object:?} {error:?}");
        self.leaves_before_it_begins(ComponentId(c), said);
        let answer = self.code.follow(ComponentId(c), said);
        if let Some(twin) = &mut self.twin {
            let same = twin.follows(&self.code, ComponentId(c), said, &answer);
            same.map_err(|wrong| vec![wrong])?;
        }
        match answer {
            Ok(followed) => {
                let wanted = if error == Some("fail") {
                    Followed::Fails
                } else {
                    Followed::OneStep
                };
                if (L::LOGGED && logs && !room) || followed != wanted {
                    return Err(vec![format!(
                        "{name}: {followed:?}, and there is room: {room}"
                    )]);
                }
                self.counts.add(name, 1);
                self.watch = watch;
                if followed == Followed::Fails {
                    self.before.clone_from(&self.host.all);
                    self.host.fail_for_its_error(c);
                    self.watch.states(&self.code, self.host.reports());
                }
                self.after(Step::Follow)
            }
            Err(error) if error.waits_for_the_store() && L::LOGGED && logs && !room => {
                self.counts.add("refused follow: LineIsFull", 1);
                let same = before.flow() == self.code.flow();
                if same {
                    self.check()
                } else {
                    Err(vec![
                        "a step that waits for the store changes the flow".to_string()
                    ])
                }
            }
            Err(error) => Err(vec![format!("{name} is refused: {error}")]),
        }
    }

    fn call(&mut self, call: (Action, usize, usize)) -> Result<(), Failure> {
        let (action, at, with) = call;
        let of_disk = matches!(action, Action::Store | Action::Accept | Action::Crash);
        let named = self.code.behind().next().is_some();
        // The flow can only refuse a step once it knows that it is behind.
        if !self.watch.around.in_step && !named && !of_disk {
            return Ok(());
        }
        if self.waits_for_a_removal(call) {
            return Ok(());
        }
        let must = self.allowed(call);
        let mut code = self.code.clone();
        let answer = self.act(&mut code, call);
        if action == Action::Crash {
            // The crash says of each component that left that it did.
            for (c, said) in self.host.reports().into_iter().enumerate() {
                self.leaves_before_it_begins(ComponentId(c), said);
            }
        }
        if let Some(mut twin) = self.twin.take() {
            let same = twin.does(&code, call, answer.as_ref().map(|_| ()), |flow| {
                self.act(flow, call)
            });
            same.map_err(|wrong| vec![wrong])?;
            self.twin = Some(twin);
            self.counts.add("a step in a new process", 1);
        }
        let name = action.model_name();
        let guard = format!("the guard of `{name}`");
        let must = if self.guards { must } else { answer.is_ok() };
        if answer.is_err() && must {
            return Err(vec![guard]);
        }
        if let Err(error) = answer {
            let why = match error {
                FlowError::Refused { reason, .. } => format!("{reason:?}"),
                FlowError::NotFollowed(_) => "NotFollowed".to_string(),
                FlowError::NotInTheGraph(_) => "NotInTheGraph".to_string(),
                other => format!("{other:?}"),
            };
            self.counts.add(format!("refused {name}: {why}"), 1);
            self.counts.add(format!("reason {why}"), 1);
            return if code == self.code {
                Ok(())
            } else {
                Err(vec![format!("`{name}` is refused and changes the flow")])
            };
        }
        let due: BTreeSet<String> = self.watch.look(&self.code, |j| {
            let events = |c| {
                let of_the_flow = j.flow_event(c).map(|command| format!("{command:?}"));
                let other = [j.object_event(c), j.error_event(c)];
                let other = other.into_iter().flatten().map(str::to_string);
                of_the_flow.into_iter().chain(other)
            };
            (0..self.host.all.len()).flat_map(events).collect()
        });
        if self.ends_a_drain(call) {
            self.counts.add(CUT, 1);
        }
        self.watch.notes(&self.code);
        let before = std::mem::replace(&mut self.code, code);
        self.counts.add(format!("action {name}"), 1);
        match action {
            Action::Command => self.watch.commanded(at, COMMANDS[with]),
            Action::Crash => {
                self.before.clone_from(&self.host.all);
                self.host.crash();
                self.watch.crashed();
                // The crash took it away with everything else that was only in the memory.
                for c in self.host.leaving() {
                    let told = self.code.leaves(c);
                    told.map_err(|error| vec![format!("a removal is refused: {error}")])?;
                }
                // LG5: the flow hears at the crash which components the graph has, so it knows of each.
                self.told = (0..self.host.all.len()).collect();
                for event in due {
                    self.counts.add(format!("a crash while {event} is due"), 1);
                }
            }
            _ => {}
        }
        if matches!(action, Action::Create | Action::Process | Action::Resize) {
            // The flow itself knows of a reader that loses its place.
            self.told = (0..self.host.all.len()).collect();
        }
        self.watch.takes_a_step(Step::Of(action, at));
        let mut after = self.after(Step::Of(action, at));
        if after.is_ok() && action == Action::Crash {
            after = self.a_new_process(&before);
        }
        unless_wrong(must, after, guard)
    }

    /// P5: the graph takes no complete restart of a component while one after it works for a
    /// removal. The flow would do it.
    fn waits_for_a_removal(&self, (action, at, _): (Action, usize, usize)) -> bool {
        action == Action::Restart && self.host.is_before_a_removal(at)
    }

    /// The component began, and the store does not have that.
    fn began_once(&self, c: ComponentId) -> bool {
        L::born(&self.code, c) != 0 && !Twin::kept_in(&self.code, c)
    }

    /// Number 7 of the list in `logged_begins.rs`: only the crashed flow knows
    /// that the component began once, so the two are not the same any more.
    fn leaves_before_it_begins(&mut self, c: ComponentId, said: drasi_graph_flow::Report) {
        if self.began_once(c)
            && said.lifecycle == Lifecycle::NotInGraph
            && self.twin.take().is_some()
        {
            self.counts.add("one that had not begun left", 1);
        }
    }

    /// The process ended with `before`, and `code` is that flow after its
    /// crash. Another process begins with what the store had. The graph repeats
    /// in it each erase that was open (LG3, LG5). `code` gets the same as lines
    /// of the script, because what a repeated erase does is not nothing for it either.
    fn a_new_process(&mut self, before: &GraphFlow<Payload, L>) -> Result<(), Failure> {
        let in_graph = self.host.in_graph();
        let Some(new) = L::joined_of_a_new_process(before, &in_graph) else {
            return Ok(());
        };
        let mut twin = Twin::new(new, self.code.flow());
        for c in self.host.leaving() {
            twin.leaves(c);
        }
        self.twin = None;
        self.counts.add("a new process", 1);
        let mut open = Vec::new();
        // Number 7 of the list in `logged_begins.rs`: the crashed flow has one more to follow.
        let mut left = false;
        for c in (0..self.host.all.len()).map(ComponentId) {
            if in_graph.contains(&c) {
                open.extend((twin.keeps(c) && !Twin::kept_in(&self.code, c)).then_some(c));
            } else if self.began_once(c) {
                left = true;
            } else if self.code.behind().all(|other| other != c) {
                // The last process had released it, and this one does it once more.
                twin.hears(c, self.host.reports()[c.0]);
                twin.stores_all();
            }
        }
        if left || !open.is_empty() {
            for (c, said) in self.host.reports().into_iter().enumerate() {
                twin.hears(ComponentId(c), said);
            }
            twin.stores_all();
            self.all_followed()?;
        }
        for c in open {
            self.counts.add("an erase that was open", 1);
            if !self.host.all[c.0].leaving {
                self.state(Event::Remove, c.0)?;
                twin.leaves(c);
            }
            self.state(Event::Leave, c.0)?;
            twin.hears(c, self.host.reports()[c.0]);
            self.all_followed()?;
            self.state(Event::Add, c.0)?;
            twin.hears(c, self.host.reports()[c.0]);
            twin.stores_all();
        }
        twin.is_the_same(&self.code).map_err(|wrong| vec![wrong])?;
        self.twin = Some(twin);
        Ok(())
    }

    fn stores_all(&mut self) -> Result<(), Failure> {
        while self.watch.watch.disk().is_some_and(|disk| disk.line > 0) {
            self.call((Action::Store, 0, 0))?;
        }
        Ok(())
    }

    fn all_followed(&mut self) -> Result<(), Failure> {
        while let Some(c) = self.watch.behind(&self.code).first().copied() {
            self.stores_all()?;
            self.follow(c)?;
        }
        self.stores_all()
    }

    /// The lines that can come next.
    fn open(&self, by_itself: bool) -> Vec<Line> {
        let mut lines = Vec::new();
        let around = &self.watch.around;
        let behind = self.watch.behind(&self.code);
        lines.extend(behind.iter().map(|c| Line::Follow(*c)));
        if around.in_step {
            for event in EVENTS {
                let all = 0..self.host.all.len();
                let can = all.filter(|c| self.host.can(event, *c, self.switch(*c)));
                if !by_itself || event.is_of_the_graph() {
                    lines.extend(can.map(|c| Line::State(event, c)));
                }
            }
        }
        let mut actions = Self::actions();
        if by_itself {
            let asked = [Action::Command, Action::Resize, Action::Crash];
            actions.retain(|action| !asked.contains(action));
        }
        let calls = every_call(&self.watch.watch.view(), &actions, &SIZES);
        let open = |call: &(Action, usize, usize)| {
            let guards = self.guards || !self.watch.around.in_step;
            if guards {
                self.allowed(*call)
            } else {
                self.act(&mut self.code.clone(), *call).is_ok()
            }
        };
        let calls = calls.into_iter().filter(open);
        let calls = calls.filter(|call| !self.waits_for_a_removal(*call));
        lines.extend(calls.map(|(action, at, with)| Line::Call(action, at, with)));
        lines
    }

    /// G7: everything goes on by itself until nothing is left to do.
    fn rest(&mut self, seed: u64) -> Result<(), Failure> {
        let mut random = Random::new(seed);
        for _ in 0..20_000 {
            let lines = self.open(true);
            if lines.is_empty() {
                let busy = self.watch.look(&self.code, |j| j.is_busy());
                if busy || !self.watch.around.in_step {
                    return Err(vec!["nothing goes on, and the work is not done".to_string()]);
                }
                self.counts.add("the graph came to rest", 1);
                return Ok(());
            }
            self.line(random.one_of(&lines))?;
        }
        if !self.guards {
            return Ok(());
        }
        Err(vec!["the graph does not come to rest".to_string()])
    }

    fn line(&mut self, line: Line) -> Result<(), Failure> {
        match line {
            Line::State(event, c) => self.state(event, c),
            Line::Follow(c) => self.follow(c),
            Line::Change(c, seed) => self.change(c, seed),
            Line::Call(action, at, with) => self.call((action, at, with)),
            Line::More(n) => {
                let watch = &mut self.watch.watch;
                for source in (0..watch.shape.n).filter(|c| watch.shape.is_source(*c)) {
                    watch.outside.changes[source] += n;
                }
                Ok(())
            }
            Line::Rest(seed) => self.rest(seed),
        }
    }
}

fn weight(runner_n: usize, seldom: &[usize; EVENTS.len()], line: &Line) -> usize {
    match line {
        Line::State(event, _) if event.is_of_the_graph() => 6_000,
        Line::State(event, _) => seldom[*event as usize] * 100 / runner_n,
        Line::Follow(_) => 20_000,
        _ => 0,
    }
}

struct Ended {
    lines: Vec<Line>,
    steps: u64,
    counts: Counts,
    failure: Option<Failure>,
}

fn random_script<L: Joined>(setup: &Setup, random: &mut Random, length: usize) -> Ended {
    let mut runner = Runner::<L>::new(setup);
    let n = runner.host.all.len();
    let mood = Mood::drawn(n, random);
    let mut seldom = [0; EVENTS.len()];
    for event in EVENTS {
        seldom[event as usize] = match event {
            Event::Add | Event::Request | Event::Retry => random.one_of(&[10, 60]),
            // With both ways they come about as often as one of the others.
            Event::Replace | Event::ReplaceAtOnce | Event::Remove | Event::RemoveAtOnce => {
                random.one_of(&[0, 0, 0, 1, 2, 6])
            }
            Event::RestartAtOnce | Event::StopFails => random.one_of(&[0, 0, 0, 1, 4]),
            _ => random.one_of(&[0, 0, 1, 4, 12]),
        };
    }
    let mut lines = Vec::new();
    let mut failure = runner.check().err();
    let add = |c| Line::State(Event::Add, c);
    let mut first: Vec<Line> = (0..n).filter(|_| random.percent(95)).map(add).collect();
    first.push(Line::More(1 + random.below(6) as u64));
    for at in 0..length {
        if failure.is_some() {
            break;
        }
        let line = if let Some(line) = first.pop() {
            line
        } else if random.percent(3) {
            Line::More(1 + random.below(8) as u64)
        } else if let Some(line) = runner.a_change(random) {
            line
        } else if at + 1 == length || random.below(150) == 0 {
            Line::Rest(random.seed ^ at as u64)
        } else if random.percent(mood.refused) {
            let view = runner.watch.watch.view();
            let calls = every_call(&view, &Runner::<L>::actions(), &SIZES);
            let weights: Vec<usize> = calls.iter().map(|call| mood.weight(&view, *call)).collect();
            let Some(at) = random.weighted(&weights) else {
                continue;
            };
            Line::Call(calls[at].0, calls[at].1, calls[at].2)
        } else {
            let open = runner.open(false);
            let view = runner.watch.watch.view();
            let weigh = |line: &Line| match line {
                // A drain is short, so a stop in it would come in almost no script.
                Line::Call(action, at, with) if runner.ends_a_drain((*action, *at, *with)) => 5_000,
                Line::Call(action, at, with) => mood.weight(&view, (*action, *at, *with)),
                other => weight(n, &seldom, other),
            };
            let weights: Vec<usize> = open.iter().map(weigh).collect();
            match random.weighted(&weights) {
                Some(at) => open[at],
                None => Line::More(2),
            }
        };
        lines.push(line);
        failure = runner.line(line).err();
    }
    Ended {
        lines,
        steps: runner.steps,
        counts: runner.counts,
        failure,
    }
}

fn given_script<L: Joined>(setup: &Setup, lines: &[Line]) -> Option<Failure> {
    let mut runner = Runner::<L>::new(setup);
    lines.iter().find_map(|line| runner.line(*line).err())
}

fn run<L: Joined>(report: &mut Report, setup: &Setup, random: &mut Random, length: usize) {
    let ended = random_script::<L>(setup, random, length);
    report.scripts += 1;
    report.steps += ended.steps;
    if ended.counts.has(CUT) {
        report.counts.add(format!("scripts in which {CUT}"), 1);
    }
    for what in [CHANGED, CHANGED_UNDER_A_READER] {
        if ended.counts.has(what) {
            report.counts.add(format!("scripts in which {what}"), 1);
        }
    }
    report.counts.join(ended.counts);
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

fn scripts<L: Joined>() -> Report {
    let (times, seed) = campaign();
    let mut report = Report::default();
    let mut next = ((seed << 32) + (1 << 31)..).map(Random::new);
    let mut random = || next.next().expect("there is always one more");
    let mut examples = modules(L::MODEL);
    // G8: the graph refuses it.
    examples.retain(|name| name != "graph_flow_cycle");
    for (name, lines) in L::directed() {
        let setup = example_graph(name, None, 0);
        let mut runner = Runner::<L>::new(&setup);
        for line in &lines {
            let ended = runner.line(*line);
            assert!(ended.is_ok(), "{name}: {line:?} of {lines:?}: {ended:?}");
        }
        report.scripts += 1;
        report.steps += runner.steps;
        report.counts.join(runner.counts);
    }
    for _ in 0..times {
        for name in &examples {
            for _ in 0..2 {
                let mut random = random();
                let setup = example_graph(name, None, random.seed);
                run::<L>(&mut report, &setup, &mut random, 250);
            }
        }
        for (name, n, all) in LARGER {
            for _ in 0..3 {
                let mut random = random();
                let setup = drawn(name, n, all, false, &mut random);
                run::<L>(&mut report, &setup, &mut random, 300);
            }
        }
        for _ in 0..40 {
            let mut random = random();
            let setup = drawn_graph(false, &mut random);
            run::<L>(&mut report, &setup, &mut random, 300);
        }
    }
    report
}

/// G4: the code does not let a paused component finish its work yet, so no script removes one.
const NOT_YET: [&str; 2] = [
    "no_component_leaves_from_its_pause",
    "no_paused_component_finishes",
];

fn reach_everything<L: Joined>(report: &Report) {
    let actions = Runner::<L>::actions();
    let actions = actions.iter().map(|a| a.model_name().to_string());
    let mut left = missing(&report.counts, "action", actions.collect());
    let events = EVENTS.iter().map(|event| format!("{event:?}"));
    left.extend(missing(&report.counts, "state", events.collect()));
    let witnesses = L::WITNESSES.iter().map(|(name, _)| *name);
    let witnesses = witnesses.filter(|name| !NOT_YET.contains(name));
    let witnesses = witnesses.map(str::to_string).collect();
    left.extend(missing(&report.counts, "witness", witnesses));
    left.extend(missing(
        &report.counts,
        "scripts in which",
        vec![CUT.to_string()],
    ));
    // G10: both ways to take a place were held back.
    let held = ["begin", "finishLoad"].map(|name| format!("{name}: SenderHasNoObject"));
    left.extend(missing(&report.counts, "refused", held.to_vec()));
    assert!(left.is_empty(), "no script reached {left:?}");
}

#[test]
fn the_properties_hold_in_random_scripts_with_states() {
    let report = scripts::<Memory>();
    report.print("the memory graph with states");
    reach_everything::<Memory>(&report);
    let changes = [CHANGED, CHANGED_UNDER_A_READER].map(str::to_string);
    let left = missing(&report.counts, "scripts in which", changes.to_vec());
    assert!(left.is_empty(), "no script reached {left:?}");
}

#[test]
fn the_properties_hold_in_random_scripts_with_states_of_the_logged_graph() {
    let report = scripts::<InMemory<Payload>>();
    report.print("the logged graph with states");
    reach_everything::<InMemory<Payload>>(&report);
    let due = [
        "Start", "Stop", "Drain", "gone", "new", "erased", "fail", "end",
    ];
    let due = due.map(|event| format!("{event} is due"));
    let left = missing(&report.counts, "a crash while", due.to_vec());
    assert!(left.is_empty(), "no script reached {left:?}");
    for what in [
        "a new process",
        "a step in a new process",
        "an erase that was open",
    ] {
        assert!(report.counts.has(what), "no script reached {what}");
    }
}

/// A script that is given, on an example graph. Every property holds after each step.
fn holds_in<L: Joined>(graph: &str, lines: &[Line]) {
    let setup = example_graph(graph, None, 0);
    assert_eq!(given_script::<L>(&setup, lines), None);
}

/// Component 1 is stopped, its sender pushes one record more, and then
/// component 1 loses its object and leaves the graph.
fn a_removal(n: usize) -> Vec<Line> {
    let store = Line::Call(Action::Store, 0, 0);
    let mut lines = at_work(n);
    lines.extend([
        Line::State(Event::Abort, 1),
        Line::Follow(1),
        store,
        Line::State(Event::Returned, 1),
        Line::More(1),
        Line::Call(Action::Create, 0, 0),
        store,
        Line::State(Event::Remove, 1),
        Line::State(Event::Dispose, 1),
        Line::Follow(1),
        store,
        Line::State(Event::Leave, 1),
    ]);
    lines
}

/// C2, G5.
#[test]
fn a_released_place_trims_the_buffer() {
    let mut lines = a_removal(2);
    lines.retain(|line| !matches!(line, Line::Call(Action::Store, ..)));
    holds_in::<Memory>("graph_flow_remove", &lines);
}

/// C2, LG3.
#[test]
fn a_released_place_trims_the_buffer_of_the_logged_graph() {
    let mut lines = a_removal(3);
    lines.push(Line::Follow(1));
    holds_in::<InMemory<Payload>>("graph_flow_logged_chain", &lines);
}

/// LG3, LG5.
#[test]
fn a_crash_does_not_forget_a_state_that_the_flow_had_not_followed() {
    let mut lines = a_removal(3);
    lines.push(Line::Call(Action::Crash, 0, 0));
    holds_in::<InMemory<Payload>>("graph_flow_logged_chain", &lines);
}

/// G6, G10. Two readers run before `orders` has an object. They wait for it,
/// and its first object restarts neither.
#[test]
fn one_change_disturbs_only_what_reads_it_also_before_the_first_object() {
    let (name, n, all) = LARGER[2];
    let draws = (0..).map(|seed| drawn(name, n, all, false, &mut Random::new(seed)));
    let begins_empty = |setup: &Setup| {
        let first = setup.graph.components().skip(1).take(2);
        first.fold(true, |all, (_, d)| {
            all && d.start == Start::Empty && d.switched_on
        })
    };
    let mut setups = draws.filter(begins_empty);
    let setup = setups.next().expect("two readers that start empty");
    let mut runner = Runner::<Memory>::new(&setup);
    let mut takes = |lines: &[Line]| {
        for line in lines {
            assert_eq!(runner.line(*line), Ok(()), "{line:?}");
        }
        runner.counts.clone()
    };
    let add = |c| Line::State(Event::Add, c);
    takes(&(0..n).map(add).collect::<Vec<_>>());
    let begin = |reader| Line::Call(Action::Begin, reader, 0);
    let held = "refused begin: SenderHasNoObject";
    for reader in [1, 2] {
        let counts = takes(&[
            Line::State(Event::Build, reader),
            Line::Follow(reader),
            Line::State(Event::Start, reader),
            Line::Follow(reader),
            begin(reader),
        ]);
        assert_eq!(counts.0.get(held), Some(&(reader as u64)));
    }
    let build = [Line::State(Event::Build, 0), Line::Follow(0)];
    let counts = takes(&[&build[..], &[begin(1), begin(2)]].concat());
    assert_eq!(counts.0.get("action begin"), Some(&2));
    let view = runner.watch.watch.view();
    for reader in [1, 2] {
        assert!(view.s.inputs[reader].iter().all(|k| view.placed(*k)));
        assert_eq!(view.c(reader).epoch, 1);
    }
}
