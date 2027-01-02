// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plain test for each rule of the plumbing and the logged graph together
//! (LG1 to LG6). The name of a test begins with its rule. A test does what the
//! graph does: it reports each change of a component and does what is due.

use std::collections::BTreeSet;

use drasi_graph_flow::{
    Action, Command, ComponentDefinition, ComponentId, ComponentState, Due, FlowError, Graph,
    Lifecycle, Logged, LoggedGraphError, Logging, Object, Output, Phase, Place, Reason, Report,
    ReportFault, Start, Switch,
};

use crate::states::{definition, from, ABORT, DRAIN};
use crate::store::{GraphFlow, MemoryStore};

/// `orders` feeds `email`, a reaction.
const ORDERS: ComponentId = ComponentId(0);
const EMAIL: ComponentId = ComponentId(1);

/// The epoch that a component begins with its first object (G6).
const FIRST: u64 = 1;

/// The component leaves the graph, and has no object.
const GONE: Report = Report {
    lifecycle: Lifecycle::NotInGraph,
    object: None,
};

/// A logged graph with the plumbing that the test plays.
#[derive(Clone, Debug)]
struct Host {
    flow: GraphFlow<u64, Logged<u64>>,
    objects: u64,
    /// The components that the definition has.
    in_graph: BTreeSet<ComponentId>,
}

impl Host {
    /// Each component is added, built and started, and `email` has its starting data.
    fn running(buffer: usize, ahead: usize) -> Self {
        let mut host = Self::new(buffer, ahead);
        host.comes_up().expect("the graph starts");
        host.stores_all();
        host
    }

    fn new(buffer: usize, ahead: usize) -> Self {
        Self::with(buffer, ahead, MemoryStore::default())
    }

    fn with(buffer: usize, ahead: usize, store: MemoryStore<u64>) -> Self {
        let definitions = vec![definition(&[buffer]), definition(&[])];
        let graph = Graph::new(definitions, [from(ORDERS, EMAIL)]).expect("a graph");
        let logging = Logging {
            ahead,
            reactions: BTreeSet::from([EMAIL]),
        };
        Self {
            flow: GraphFlow::logged(graph, logging, store).expect("a logged graph"),
            objects: 0,
            in_graph: BTreeSet::new(),
        }
    }

    /// The graph builds and starts what has no object, and what has no data loads.
    fn comes_up(&mut self) -> Result<(), FlowError> {
        for c in [ORDERS, EMAIL] {
            if self.object(c).is_none() {
                self.builds(c)?;
            }
            assert_eq!(self.goes(c, Lifecycle::Running)?, Due::Nothing);
            if self.state(c).phase == Phase::New {
                self.waits(|flow| flow.open_streams(c))?;
                self.waits(|flow| flow.finish_load(c))?;
            }
        }
        Ok(())
    }

    /// Makes a call again after each step of the store that it waits for.
    fn waits<T>(
        &mut self,
        mut call: impl FnMut(&mut GraphFlow<u64, Logged<u64>>) -> Result<T, FlowError>,
    ) -> Result<T, FlowError> {
        loop {
            match call(&mut self.flow) {
                Err(error) if error.waits_for_the_store() => self.flow.store()?,
                answer => return answer,
            }
        }
    }

    fn builds(&mut self, c: ComponentId) -> Result<(), FlowError> {
        self.defines(c, Lifecycle::AtRest);
        self.objects += 1;
        let object = Object {
            number: self.objects,
            keeps_data: false,
        };
        let report = Report {
            lifecycle: Lifecycle::AtRest,
            object: Some(object),
        };
        self.waits(|flow| flow.changed(c, report)).map(|_| ())
    }

    fn report(&self, c: ComponentId, lifecycle: Lifecycle) -> Report {
        Report {
            lifecycle,
            object: self.object(c),
        }
    }

    /// The state changes, and the object stays.
    fn goes(&mut self, c: ComponentId, lifecycle: Lifecycle) -> Result<Due, FlowError> {
        let report = self.report(c, lifecycle);
        self.waits(|flow| flow.changed(c, report))
    }

    fn stops(&mut self, c: ComponentId) {
        assert_eq!(self.goes(c, ABORT), Ok(Due::StopMayReturn));
        assert_eq!(self.goes(c, Lifecycle::AtRest), Ok(Due::Nothing));
    }

    /// The object is disposed. The component stays in the graph, or it leaves.
    fn loses_its_object(&mut self, c: ComponentId, lifecycle: Lifecycle) {
        self.defines(c, lifecycle);
        let report = Report {
            lifecycle,
            object: None,
        };
        let answer = self.waits(|flow| flow.changed(c, report));
        assert_eq!(answer, Ok(Due::Nothing));
    }

    fn pushes(&mut self, change: u64) -> Result<(), FlowError> {
        let output = Output {
            port: 0,
            payload: change,
        };
        self.waits(|flow| flow.create(ORDERS, change, vec![output.clone()]))
    }

    /// `email` takes a stored record and processes it.
    fn delivers(&mut self) -> Option<u64> {
        let next = self.flow.flow().next_to_take(EMAIL)?;
        let ticket = self.flow.take(next).expect("the join takes it");
        let record = self.flow.flow().next_record(EMAIL).expect("a record");
        let change = record.record.payload;
        self.waits(|flow| flow.process(ticket, Vec::new()))
            .expect("one step");
        Some(change)
    }

    fn stores_all(&mut self) {
        while self.behind_by() > 0 {
            self.flow.store().expect("the store takes it");
        }
    }

    /// The process ends and starts again. The definition is as it was (LG5).
    fn crashes(&mut self) {
        self.flow.crash(&self.in_graph).expect("a crash");
    }

    /// The definition changes, before the flow hears of it.
    fn defines(&mut self, c: ComponentId, lifecycle: Lifecycle) {
        if lifecycle == Lifecycle::NotInGraph {
            self.in_graph.remove(&c);
        } else {
            self.in_graph.insert(c);
        }
    }

    // ---- The questions

    fn lifecycle(&self, c: ComponentId) -> Lifecycle {
        self.flow.joint(c).expect("a component").lifecycle
    }

    /// How many steps the store is behind.
    fn behind_by(&self) -> usize {
        self.flow.flow().log().line().len()
    }

    fn object(&self, c: ComponentId) -> Option<Object> {
        let number = self.flow.joint(c).expect("a component").object?;
        Some(Object {
            number,
            keeps_data: false,
        })
    }

    fn state(&self, c: ComponentId) -> &ComponentState {
        &self.flow.flow().world().components[c.0]
    }

    /// How many records the buffer of `orders` keeps.
    fn kept(&self) -> usize {
        self.flow.flow().world().buffers[0].records.len()
    }

    fn place(&self) -> Place {
        self.flow.flow().world().readings[0].place
    }

    /// `email` was slow: a push took its place, and the graph has failed it.
    fn with_email_failed_for_its_error(ahead: usize) -> Self {
        let mut host = Self::running(1, ahead);
        host.pushes(1).expect("a push");
        host.stores_all();
        host.pushes(2).expect("a push that takes the place");
        assert_eq!(
            host.goes(EMAIL, Lifecycle::Running),
            Ok(Due::FailForItsError)
        );
        host.stops(EMAIL);
        host.stores_all();
        host
    }
}

// ---- LG1

#[test]
fn lg1_a_change_that_follows_a_state_goes_through_the_line_of_writes() {
    let mut host = Host::running(2, 4);
    host.stops(ORDERS);
    assert_eq!(host.behind_by(), 1);
    let switch = |host: &Host| host.flow.flow().log().store().stored().components[&ORDERS].switch;
    assert_eq!(switch(&host), Switch::On);
    host.stores_all();
    assert_eq!(switch(&host), Switch::Off);
}

#[test]
fn lg1_while_the_flow_has_not_followed_a_state_only_the_store_goes_on() {
    let mut host = Host::running(2, 1);
    host.pushes(1).expect("a push");
    let report = host.report(EMAIL, ABORT);
    let waits = host.flow.changed(EMAIL, report);
    assert!(waits.is_err_and(|error| error.waits_for_the_store()));
    assert_eq!(host.flow.behind().collect::<Vec<_>>(), [EMAIL]);
    let not_followed = Err(FlowError::NotFollowed(EMAIL));
    let k = from(ORDERS, EMAIL);
    assert_eq!(host.flow.take(k).map(|_| ()), not_followed);
    assert_eq!(host.flow.hold(EMAIL), not_followed);
    assert_eq!(host.flow.command(ORDERS, Command::Stop), not_followed);
    host.flow.store().expect("the store goes on");
    host.flow.accept(ORDERS).expect("the change is stored");
    assert_eq!(host.flow.changed(EMAIL, report), Ok(Due::StopMayReturn));
    assert_eq!(host.flow.behind().count(), 0);
}

#[test]
fn lg1_a_stop_with_a_drain_returns_after_the_drain() {
    let mut host = Host::running(2, 4);
    host.pushes(1).expect("a push");
    host.stores_all();
    assert_eq!(host.goes(EMAIL, DRAIN), Ok(Due::Nothing));
    assert_eq!(host.flow.stop_may_return(EMAIL), Ok(false));
    assert_eq!(host.delivers(), Some(1));
    host.flow.finish_drain(EMAIL).expect("the drain is over");
    assert_eq!(host.flow.stop_may_return(EMAIL), Ok(true));
}

/// The stop is a step on the line of writes, and a crash after it leaves the switch off (LG5).
#[test]
fn f2_lg1_a_stop_ends_a_drain_of_the_logged_graph_at_once() {
    let mut host = Host::running(4, 1);
    for change in [1, 2] {
        host.pushes(change).expect("a push");
    }
    host.stores_all();
    host.flow.command(EMAIL, Command::Drain).expect("a drain");
    let waits = host.flow.command(EMAIL, Command::Stop);
    assert!(waits.is_err_and(|error| error.waits_for_the_store()));
    assert_eq!(host.flow.switch(EMAIL), Ok(Switch::Draining));
    host.stores_all();
    host.flow
        .take(from(ORDERS, EMAIL))
        .expect("the join takes it");
    host.flow.command(EMAIL, Command::Stop).expect("a stop");
    assert_eq!(host.flow.switch(EMAIL), Ok(Switch::Off));
    assert!(host.state(EMAIL).inside.is_empty());
    host.stores_all();
    host.crashes();
    host.comes_up().expect("the graph starts");
    host.stores_all();
    assert_eq!(host.flow.switch(EMAIL), Ok(Switch::Off));
    host.flow.command(EMAIL, Command::Start).expect("a start");
    host.stores_all();
    assert_eq!([host.delivers(), host.delivers()], [Some(1), Some(2)]);
    assert_eq!(host.delivers(), None);
}

/// The graph hears of the error at once. What follows it waits for the store.
#[test]
fn lg1_lg6_a_full_line_does_not_hold_back_that_a_component_must_fail() {
    let mut host = Host::running(1, 1);
    host.pushes(1).expect("a push");
    host.stores_all();
    host.pushes(2).expect("a push that takes the place");
    assert_eq!(host.behind_by(), 1);
    let report = host.report(EMAIL, Lifecycle::Running);
    assert_eq!(host.flow.changed(EMAIL, report), Ok(Due::FailForItsError));
    assert_eq!(host.flow.switch(EMAIL), Ok(Switch::On));
    assert_eq!(host.goes(EMAIL, ABORT), Ok(Due::StopMayReturn));
}

// ---- LG2, LG3: a new object, and a removal

#[test]
fn lg2_a_new_object_goes_on_from_what_the_graph_kept() {
    let mut host = Host::running(3, 4);
    host.pushes(1).expect("a push");
    host.stores_all();
    host.stops(EMAIL);
    host.loses_its_object(EMAIL, Lifecycle::AtRest);
    host.pushes(2).expect("a push while `email` has no object");
    host.stores_all();
    host.comes_up().expect("it is built and starts");
    assert_eq!(
        (host.state(EMAIL).epoch, host.place()),
        (FIRST, Place::Placed)
    );
    assert_eq!((host.delivers(), host.delivers()), (Some(1), Some(2)));
}

#[test]
fn lg2_a_new_object_of_a_sender_moves_no_reader() {
    let mut host = Host::running(3, 4);
    host.pushes(1).expect("a push");
    host.stops(ORDERS);
    host.loses_its_object(ORDERS, Lifecycle::AtRest);
    host.comes_up().expect("it is built and starts");
    host.pushes(2).expect("a push");
    host.stores_all();
    assert_eq!(
        (host.state(ORDERS).epoch, host.state(ORDERS).made),
        (FIRST, 2)
    );
    assert_eq!((host.delivers(), host.delivers()), (Some(1), Some(2)));
}

/// No model has this for a graph that logs its data.
#[test]
fn an_object_that_takes_the_place_of_another_in_one_step_is_refused() {
    let mut host = Host::running(1, 4);
    host.stops(EMAIL);
    let report = Report {
        lifecycle: Lifecycle::AtRest,
        object: Some(Object {
            number: 99,
            keeps_data: true,
        }),
    };
    let before = host.flow.clone();
    assert_eq!(
        host.flow.changed(EMAIL, report),
        Err(FlowError::ImpossibleReport {
            component: EMAIL,
            fault: ReportFault::ExchangedInALoggedGraph,
        })
    );
    assert_eq!(host.flow, before);
}

#[test]
fn lg3_a_removal_erases_and_a_component_that_is_added_again_begins_again() {
    let mut host = Host::running(3, 4);
    host.pushes(1).expect("a push");
    host.stores_all();
    host.stops(EMAIL);
    host.loses_its_object(EMAIL, Lifecycle::AtRest);
    assert_eq!(host.place(), Place::Placed);
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    assert_eq!(host.place(), Place::None);
    // The release goes to the store as every other change does.
    let stored = |host: &Host| host.flow.flow().log().store().stored().clone();
    let k = from(ORDERS, EMAIL);
    assert_eq!(stored(&host).readings[&k].place, Place::Placed);
    host.stores_all();
    assert_eq!(stored(&host).readings[&k].place, Place::None);
    assert_eq!(host.flow.born(EMAIL), Ok(0));
    host.comes_up().expect("it is added again");
    assert!(host.state(EMAIL).epoch > FIRST);
    assert_eq!(host.delivers(), None);
}

/// The records that only `email` had not processed leave the buffer in the
/// step that releases its position, and leave the store with it.
#[test]
fn lg3_c2_a_buffer_keeps_nothing_for_a_component_that_left_the_graph() {
    let mut host = Host::running(3, 4);
    host.pushes(1).expect("a push");
    host.stores_all();
    host.stops(EMAIL);
    host.loses_its_object(EMAIL, Lifecycle::AtRest);
    let stored = |host: &Host| {
        let buffers = &host.flow.flow().log().store().stored().buffers;
        buffers[&from(ORDERS, EMAIL).from].records.len()
    };
    // LG2: while it stays in the graph, the record waits for its next object.
    host.stores_all();
    assert_eq!((host.kept(), stored(&host)), (1, 1));
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    assert_eq!((host.kept(), stored(&host)), (0, 1));
    host.stores_all();
    assert_eq!(stored(&host), 0);
}

/// The crash comes before the store has the release. LG5: the definition has
/// no `email` any more, and so the graph releases its position again.
#[test]
fn lg3_a_removal_that_a_crash_took_back_is_carried_out_after_it() {
    let mut host = Host::running(3, 4);
    host.stops(EMAIL);
    host.stores_all();
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    host.crashes();
    assert_eq!(host.place(), Place::Placed);
    assert!(host.flow.behind().any(|c| c == EMAIL));
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    assert_eq!(host.place(), Place::None);
}

/// `email` has no object, and it leaves the graph while the line is full. The
/// process ends before the flow has followed the removal, whether the graph
/// had reported it (and the flow waited for the store) or not.
#[test]
fn lg3_lg5_a_crash_does_not_forget_a_removal_that_the_flow_had_not_followed() {
    for reported in [true, false] {
        let mut host = Host::running(4, 1);
        host.stops(EMAIL);
        host.loses_its_object(EMAIL, Lifecycle::AtRest);
        host.stores_all();
        host.pushes(1).expect("a push that fills the line");
        host.defines(EMAIL, Lifecycle::NotInGraph);
        if reported {
            let answer = host.flow.changed(EMAIL, GONE);
            assert!(answer.is_err_and(|error| error.waits_for_the_store()));
        }
        host.crashes();
        assert_eq!(host.lifecycle(EMAIL), Lifecycle::NotInGraph);
        assert!(host.flow.behind().any(|c| c == EMAIL));
        host.loses_its_object(ORDERS, Lifecycle::AtRest);
        // LG1: no data goes on before the flow has followed the removal.
        let push = host.flow.create(ORDERS, 1, Vec::new());
        assert_eq!(push, Err(FlowError::NotFollowed(EMAIL)));
        host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
        assert_eq!((host.place(), host.flow.born(EMAIL)), (Place::None, Ok(0)));
        // LG3: added again it begins again, and gets nothing that was sent before.
        host.comes_up().expect("it is added again");
        assert_eq!(host.state(EMAIL).epoch, FIRST + 1);
        host.pushes(2).expect("a push");
        host.stores_all();
        assert_eq!((host.delivers(), host.delivers()), (Some(2), None));
    }
}

/// P5: that a component leaves for good is only in the memory. So it needs no room on the line of
/// writes, and after a crash only the definition says who is in the graph.
#[test]
fn lg1_lg5_that_a_component_leaves_is_not_on_the_line_and_a_crash_forgets_it() {
    let mut host = Host::running(2, 1);
    host.pushes(1).expect("a push that fills the line");
    host.flow.leaves(EMAIL).expect("it leaves");
    assert!(host.state(EMAIL).leaves);
    assert_eq!(host.behind_by(), 1);
    host.crashes();
    host.comes_up().expect("the graph starts");
    assert!(!host.state(EMAIL).leaves);
}

/// LG4, LG5: whether the flow had heard of a change and waited for the store, or
/// had not heard of it yet, is the same after a crash. What counts is the definition.
#[test]
fn lg5_a_change_that_waits_for_the_store_at_a_crash_leaves_nothing() {
    let object = |host: &mut Host| {
        host.objects += 1;
        Some(Object {
            number: host.objects,
            keeps_data: false,
        })
    };
    let mut cases: Vec<(&str, Host, Report)> = Vec::new();
    let running = || Host::running(4, 1);
    for (what, lifecycle) in [("a stop", ABORT), ("a drain", DRAIN)] {
        let host = running();
        let report = host.report(EMAIL, lifecycle);
        cases.push((what, host, report));
    }
    let mut host = running();
    host.stops(EMAIL);
    let report = host.report(EMAIL, Lifecycle::Running);
    cases.push(("a start", host.clone(), report));
    host.loses_its_object(EMAIL, Lifecycle::AtRest);
    cases.push(("a removal", host.clone(), GONE));
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    let report = Report {
        lifecycle: Lifecycle::AtRest,
        object: object(&mut host),
    };
    cases.push(("an addition", host, report));
    let host = Host::with_email_failed_for_its_error(1);
    let report = host.report(EMAIL, Lifecycle::Running);
    cases.push(("a start of a component in error", host, report));
    for (what, mut host, report) in cases {
        host.stores_all();
        host.pushes(9).expect("a push that fills the line");
        host.defines(EMAIL, report.lifecycle);
        let mut unheard = host.clone();
        let answer = host.flow.changed(EMAIL, report);
        assert!(
            answer.is_err_and(|error| error.waits_for_the_store()),
            "{what}: {answer:?}"
        );
        host.crashes();
        unheard.crashes();
        assert_eq!(host.flow, unheard.flow, "{what}");
        let expected = match report.lifecycle {
            Lifecycle::NotInGraph => Lifecycle::NotInGraph,
            _ => Lifecycle::AtRest,
        };
        assert_eq!(host.lifecycle(EMAIL), expected, "{what}");
    }
}

#[test]
fn lg5_a_crash_refuses_a_definition_with_a_component_that_the_graph_does_not_have() {
    let mut host = Host::running(4, 1);
    let before = host.flow.clone();
    let unknown = ComponentId(7);
    assert_eq!(
        host.flow.crash(&BTreeSet::from([ORDERS, unknown])),
        Err(FlowError::UnknownComponent(unknown))
    );
    assert_eq!(host.flow, before);
}

// ---- LG4, LG5: a crash

#[test]
fn lg4_after_a_crash_every_component_is_built_again_and_goes_on() {
    let mut host = Host::running(3, 4);
    host.pushes(1).expect("a push");
    host.stores_all();
    host.pushes(2).expect("a push that the store does not have");
    host.crashes();
    assert!([ORDERS, EMAIL].iter().all(|c| host.object(*c).is_none()));
    assert_eq!(host.state(ORDERS).made, 1);
    host.comes_up().expect("the graph starts");
    host.pushes(2).expect("the outside pushes it again");
    host.stores_all();
    assert_eq!((host.delivers(), host.delivers()), (Some(1), Some(2)));
    assert!([ORDERS, EMAIL]
        .iter()
        .all(|c| host.state(*c).epoch == FIRST));
}

#[test]
fn lg4_a_component_whose_beginning_is_not_stored_begins_again_with_the_same_epoch() {
    let mut host = Host::running(3, 4);
    host.stops(EMAIL);
    host.loses_its_object(EMAIL, Lifecycle::AtRest);
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    host.stores_all();
    host.builds(EMAIL).expect("it is added again");
    let epoch = host.state(EMAIL).epoch;
    host.crashes();
    assert_eq!(host.state(EMAIL).epoch, epoch - 1);
    host.builds(EMAIL).expect("it is built again");
    assert_eq!(host.state(EMAIL).epoch, epoch);
    assert_eq!(host.flow.born(EMAIL), Ok(epoch));
}

#[test]
fn lg5_a_crash_takes_back_no_part_of_the_definition() {
    let mut host = Host::running(3, 4);
    host.flow
        .command(ORDERS, Command::Stop)
        .expect("the user sets the switch");
    host.stops(EMAIL);
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    // The store has none of this.
    host.crashes();
    let joint = |c| *host.flow.joint(c).expect("a component");
    assert_eq!((joint(ORDERS).on, joint(EMAIL).on), (false, true));
    assert_eq!(joint(ORDERS).lifecycle, Lifecycle::AtRest);
    assert_eq!(joint(EMAIL).lifecycle, Lifecycle::NotInGraph);
}

// ---- LG4, G10: which reader waits after a crash

/// A second reaction. Here `orders` feeds `email` and `audit`, which start empty.
const AUDIT: ComponentId = ComponentId(2);

/// The answer to a `begin` that G10 holds back.
const HELD: Result<(), FlowError> = Err(FlowError::Refused {
    action: Action::Begin,
    reason: Reason::SenderHasNoObject,
});

impl Host {
    fn with_two_empty_readers(ahead: usize) -> Self {
        let reader = ComponentDefinition {
            start: Start::Empty,
            ..definition(&[])
        };
        let definitions = vec![definition(&[2]), reader.clone(), reader];
        let inputs = [from(ORDERS, EMAIL), from(ORDERS, AUDIT)];
        let graph = Graph::new(definitions, inputs).expect("a graph");
        let logging = Logging {
            ahead,
            reactions: BTreeSet::from([EMAIL, AUDIT]),
        };
        let store = MemoryStore::default();
        Self {
            flow: GraphFlow::logged(graph, logging, store).expect("a logged graph"),
            objects: 0,
            in_graph: BTreeSet::new(),
        }
    }

    fn builds_and_starts(&mut self, c: ComponentId) {
        self.builds(c).expect("an object");
        assert_eq!(self.goes(c, Lifecycle::Running), Ok(Due::Nothing));
    }

    fn awaited(&self, c: ComponentId) -> Vec<ComponentId> {
        let senders = self.flow.senders_without_an_object(c);
        senders.expect("a component").into_iter().collect()
    }
}

#[test]
fn g10_lg4_after_a_crash_only_a_reader_without_a_place_waits() {
    for ahead in [0, 2] {
        let mut host = Host::with_two_empty_readers(ahead);
        for c in [ORDERS, EMAIL, AUDIT] {
            host.builds_and_starts(c);
        }
        host.waits(|flow| flow.begin(EMAIL)).expect("it begins");
        host.pushes(1).expect("a push");
        host.stores_all();
        host.crashes();
        host.stores_all();
        // The graph says of `orders` that it does not run any more, and builds the readers first.
        assert_eq!(host.goes(ORDERS, Lifecycle::AtRest), Ok(Due::Nothing));
        for c in [EMAIL, AUDIT] {
            host.builds_and_starts(c);
        }
        host.stores_all();
        // `email` has its place in the store, and goes on from there before `orders` is built.
        assert!(host.awaited(EMAIL).is_empty());
        assert_eq!(host.place(), Place::Placed);
        assert_eq!(host.delivers(), Some(1));
        host.stores_all();
        assert_eq!(host.awaited(AUDIT), [ORDERS]);
        assert_eq!(host.flow.begin(AUDIT), HELD);
        host.builds_and_starts(ORDERS);
        assert!(host.awaited(AUDIT).is_empty());
        host.waits(|flow| flow.begin(AUDIT)).expect("it begins");
        assert_eq!([EMAIL, AUDIT].map(|c| host.state(c).epoch), [FIRST; 2]);
        host.pushes(2).expect("a push");
        host.stores_all();
        assert_eq!(host.delivers(), Some(2));
    }
}

/// `orders` has no object, and the store has not every step of it: the first is the answer.
#[test]
fn g10_a15_a_sender_without_an_object_is_named_before_one_that_is_not_stored() {
    let mut host = Host::with_two_empty_readers(8);
    for c in [ORDERS, AUDIT] {
        host.builds_and_starts(c);
    }
    host.stops(ORDERS);
    host.loses_its_object(ORDERS, Lifecycle::AtRest);
    assert!(host.behind_by() > 0);
    assert_eq!(host.flow.begin(AUDIT), HELD);
    assert!(!HELD.is_err_and(|error| error.waits_for_the_store()));
    // With the object back, the store is what it waits for.
    host.builds(ORDERS).expect("an object");
    let waits = Err(FlowError::Refused {
        action: Action::Begin,
        reason: Reason::SenderNotStored,
    });
    assert_eq!(host.flow.begin(AUDIT), waits);
    host.waits(|flow| flow.begin(AUDIT)).expect("it begins");
}

// ---- LG6: a reader that is in error

#[test]
fn lg6_a_start_request_ends_the_error_through_the_line_of_writes() {
    let mut host = Host::with_email_failed_for_its_error(4);
    let stored = |host: &Host| {
        let stored = host.flow.flow().log().store().stored();
        stored.readings[&from(ORDERS, EMAIL)].in_error
    };
    assert!(stored(&host));
    assert_eq!(host.goes(EMAIL, Lifecycle::Running), Ok(Due::Nothing));
    assert_eq!(host.flow.is_in_error(EMAIL), Ok(false));
    assert!(stored(&host));
    host.stores_all();
    assert!(!stored(&host));
    // B6: by itself it now starts completely.
    host.flow.restart(EMAIL).expect("a complete restart");
    host.comes_up().expect("it loads");
    host.pushes(3).expect("a push");
    host.stores_all();
    assert_eq!(host.delivers(), Some(3));
}

/// The end of the error waits for the store as every other change does, and no data goes on before it.
#[test]
fn lg1_lg6_no_data_goes_on_while_the_end_of_an_error_waits_for_the_store() {
    let mut host = Host::with_email_failed_for_its_error(2);
    host.stops(ORDERS);
    assert_eq!(host.goes(ORDERS, Lifecycle::Running), Ok(Due::Nothing));
    host.flow.store().expect("the stop of `orders` is stored");
    // The start of `email` takes the last place on the line, and the end of its error has none.
    let report = host.report(EMAIL, Lifecycle::Running);
    let answer = host.flow.changed(EMAIL, report);
    assert!(answer.is_err_and(|error| error.waits_for_the_store()));
    assert_eq!(host.flow.switch(EMAIL), Ok(Switch::On));
    assert_eq!(host.flow.is_in_error(EMAIL), Ok(true));
    assert_eq!(host.flow.behind().collect::<Vec<_>>(), [EMAIL]);
    host.flow.store().expect("the store goes on");
    let push = host.flow.create(ORDERS, 3, Vec::new());
    assert_eq!(push, Err(FlowError::NotFollowed(EMAIL)));
    assert_eq!(host.flow.changed(EMAIL, report), Ok(Due::Nothing));
    assert_eq!(host.flow.is_in_error(EMAIL), Ok(false));
    assert_eq!(host.flow.behind().count(), 0);
}

/// The same when the user has the switch off. Then the end of the error is the
/// only thing that the flow has to do for the component.
#[test]
fn lg1_lg6_no_data_goes_on_while_the_end_of_an_error_with_the_switch_off_waits() {
    let mut host = Host::with_email_failed_for_its_error(1);
    let off = host.flow.command(EMAIL, Command::Stop);
    off.expect("the user sets the switch");
    host.pushes(3).expect("a push that fills the line");
    let report = host.report(EMAIL, Lifecycle::Running);
    let answer = host.flow.changed(EMAIL, report);
    assert!(answer.is_err_and(|error| error.waits_for_the_store()));
    assert_eq!(host.flow.behind().collect::<Vec<_>>(), [EMAIL]);
    host.flow.store().expect("the store goes on");
    let push = host.flow.create(ORDERS, 4, Vec::new());
    assert_eq!(push, Err(FlowError::NotFollowed(EMAIL)));
    assert_eq!(host.flow.changed(EMAIL, report), Ok(Due::Nothing));
    assert_eq!(host.flow.is_in_error(EMAIL), Ok(false));
    assert_eq!(host.flow.behind().count(), 0);
}

#[test]
fn lg6_a_new_object_and_a_crash_do_not_end_the_error() {
    let failed = Host::with_email_failed_for_its_error(4);
    let mut rebuilt = failed.clone();
    rebuilt.loses_its_object(EMAIL, Lifecycle::AtRest);
    let mut crashed = failed;
    crashed.crashes();
    for mut host in [rebuilt, crashed] {
        host.builds(EMAIL).expect("a new object");
        assert_eq!(host.flow.is_in_error(EMAIL), Ok(true));
        // The failure on record is gone, so the graph fails it again.
        assert_eq!(
            host.goes(EMAIL, Lifecycle::Running),
            Ok(Due::FailForItsError)
        );
        host.stops(EMAIL);
        assert_eq!(host.goes(EMAIL, Lifecycle::Running), Ok(Due::Nothing));
        assert_eq!(host.flow.is_in_error(EMAIL), Ok(false));
    }
}

#[test]
fn lg6_a_removal_ends_the_error() {
    let mut host = Host::with_email_failed_for_its_error(4);
    host.loses_its_object(EMAIL, Lifecycle::AtRest);
    host.loses_its_object(EMAIL, Lifecycle::NotInGraph);
    assert_eq!(host.flow.is_in_error(EMAIL), Ok(false));
}

// ---- A crash at every write

/// A host that starts, stops, removes and adds `email` while data flows.
fn play(host: &mut Host) -> Result<(), FlowError> {
    host.comes_up()?;
    for change in 1..=2 {
        host.pushes(change)?;
    }
    assert_eq!(host.goes(EMAIL, ABORT)?, Due::StopMayReturn);
    assert_eq!(host.goes(EMAIL, Lifecycle::AtRest)?, Due::Nothing);
    for lifecycle in [Lifecycle::AtRest, Lifecycle::NotInGraph] {
        let gone = Report {
            lifecycle,
            object: None,
        };
        host.defines(EMAIL, lifecycle);
        let due = host.waits(|flow| flow.changed(EMAIL, gone))?;
        assert_eq!(due, Due::Nothing);
    }
    host.pushes(3)?;
    host.comes_up()?;
    host.pushes(4)?;
    while host.behind_by() > 0 {
        host.flow.store()?;
    }
    Ok(())
}

#[test]
fn lg4_a_crash_at_every_write_leaves_a_graph_that_comes_up_and_delivers() {
    for ahead in 0..=2 {
        let mut whole = Host::new(4, ahead);
        play(&mut whole).expect("the whole script");
        let writes = whole.flow.flow().log().store().writes();
        assert!(writes >= 10, "the script has {writes} writes");
        for at in 2..=writes {
            let mut host = Host::with(4, ahead, MemoryStore::that_fails_at(at));
            assert_eq!(play(&mut host), Err(FlowError::StoreFailed), "write {at}");
            host.crashes();
            for c in host.flow.behind().collect::<Vec<_>>() {
                let lifecycle = host.flow.joint(c).expect("a component").lifecycle;
                host.loses_its_object(c, lifecycle);
            }
            assert_eq!(host.flow.behind().count(), 0);
            host.comes_up().expect("the graph comes up");
            // The outside pushes what the store did not have, and one change more.
            let made = host.state(ORDERS).made;
            let mut arrived = Vec::new();
            for change in made..=5 {
                if change > made {
                    host.pushes(change).expect("a push");
                }
                host.stores_all();
                arrived.extend(std::iter::from_fn(|| host.delivers()));
            }
            let expected: Vec<u64> = (made + 1..=5).collect();
            assert!(
                arrived.ends_with(&expected) && arrived.windows(2).all(|w| w[0] < w[1]),
                "{ahead} ahead, write {at}: {arrived:?} arrived, and {made} were stored"
            );
        }
    }
}

#[test]
fn a_logged_graph_with_a_buffer_that_grows_by_itself_is_refused() {
    let grows = ComponentDefinition {
        grows_before_push: true,
        ..definition(&[1])
    };
    let graph = Graph::new(vec![grows], []).expect("a graph");
    let answer = GraphFlow::logged(graph, Logging::default(), MemoryStore::<u64>::default());
    assert!(matches!(answer, Err(LoggedGraphError::Graph(_))));
}
