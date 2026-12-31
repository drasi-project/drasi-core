// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plain test for each rule of the plumbing and the flow together (G1 to
//! G10), and of a change of a host while data flows (UF1 to UF5). The name of a
//! test begins with its rule. A test does what the graph does: it reports each
//! change of a component and does what is due.

use std::num::NonZeroUsize;

use drasi_graph_flow::{
    Action, Command, ComponentDefinition, ComponentId, ComponentState, Connection, Doing, Due,
    FlowError, Graph, GraphError, GraphFlow, Lifecycle, Object, Output, Phase, Place, PortId,
    Reason, Report, ReportFault, Start, Switch, Ticket,
};

/// `orders` feeds `big-orders`, which feeds `email`.
const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const EMAIL: ComponentId = ComponentId(2);

/// In the diamond `orders` feeds `big-orders` and `rush-orders`, and `all-orders` reads both.
const RUSH_ORDERS: ComponentId = ComponentId(2);
const ALL_ORDERS: ComponentId = ComponentId(3);

pub(crate) const DRAIN: Lifecycle = Lifecycle::Stopping { abort: false };
pub(crate) const ABORT: Lifecycle = Lifecycle::Stopping { abort: true };

/// A graph with the plumbing that the test plays.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Host {
    pub(crate) flow: GraphFlow<u64>,
    objects: u64,
}

pub(crate) fn definition(ports: &[usize]) -> ComponentDefinition {
    let size = |n: usize| NonZeroUsize::new(n).expect("a size that is not zero");
    ComponentDefinition {
        start: Start::FromInputs,
        switched_on: true,
        grows_before_push: false,
        window: 0,
        read_ahead: size(1),
        ports: ports.iter().map(|n| size(*n)).collect(),
    }
}

/// The connection of a reader to the first OUT port of a sender.
pub(crate) fn from(sender: ComponentId, reader: ComponentId) -> Connection {
    Connection {
        from: PortId {
            component: sender,
            port: 0,
        },
        reader,
    }
}

impl Host {
    pub(crate) fn new(flow: GraphFlow<u64>) -> Self {
        Self { flow, objects: 0 }
    }

    fn of(components: Vec<ComponentDefinition>, connections: &[Connection]) -> Self {
        let graph = Graph::new(components, connections.iter().copied()).expect("a graph");
        Self::new(GraphFlow::new(graph).expect("a graph with states"))
    }

    // ---- What the graph does with a component

    pub(crate) fn report(
        &mut self,
        c: ComponentId,
        lifecycle: Lifecycle,
        object: Option<Object>,
    ) -> Due {
        self.flow
            .changed(c, Report { lifecycle, object })
            .expect("a report that can be")
    }

    pub(crate) fn object(&self, c: ComponentId) -> Option<Object> {
        let number = self.flow.joint(c).expect("a component").object?;
        Some(Object {
            number,
            keeps_data: false,
        })
    }

    /// The state changes, and the object stays.
    pub(crate) fn goes(&mut self, c: ComponentId, lifecycle: Lifecycle) -> Due {
        self.report(c, lifecycle, self.object(c))
    }

    fn new_object(&mut self, keeps_data: bool) -> Object {
        self.objects += 1;
        Object {
            number: self.objects,
            keeps_data,
        }
    }

    /// The graph builds an object for the component.
    pub(crate) fn build(&mut self, c: ComponentId) {
        let object = self.new_object(false);
        assert_eq!(
            self.report(c, Lifecycle::AtRest, Some(object)),
            Due::Nothing
        );
    }

    pub(crate) fn runs(&mut self, c: ComponentId) {
        assert_eq!(self.goes(c, Lifecycle::Running), Due::Nothing);
    }

    /// The object is built and started, and has its starting data.
    pub(crate) fn begins(&mut self, c: ComponentId) {
        self.build(c);
        self.runs(c);
        self.loads(c);
    }

    pub(crate) fn loads(&mut self, c: ComponentId) {
        if self.state(c).phase == Phase::New {
            self.flow.open_streams(c).expect("the streams open");
            self.flow.finish_load(c).expect("the load ends");
        }
    }

    /// A stop with a drain that has nothing to finish.
    pub(crate) fn stops(&mut self, c: ComponentId) {
        if self.goes(c, DRAIN) == Due::Nothing {
            self.flow.finish_drain(c).expect("the drain is over");
        }
        assert_eq!(self.flow.stop_may_return(c), Ok(true));
        assert_eq!(self.goes(c, Lifecycle::AtRest), Due::Nothing);
    }

    /// The component fails: `stop` with `StopMode::Abort`, and then it is Failed.
    fn fails(&mut self, c: ComponentId) {
        assert_eq!(self.goes(c, ABORT), Due::StopMayReturn);
        assert_eq!(self.goes(c, Lifecycle::AtRest), Due::Nothing);
    }

    /// The graph does what is due for a component that a push moved off.
    fn is_failed_for_its_error(&mut self, c: ComponentId) {
        assert_eq!(self.goes(c, Lifecycle::Running), Due::FailForItsError);
        // The flow takes it as stopped at once, before the graph has called `stop`.
        assert_eq!(self.switch(c), Switch::Off);
        self.fails(c);
    }

    /// The component leaves the graph.
    pub(crate) fn leaves(&mut self, c: ComponentId) {
        self.stops(c);
        assert_eq!(self.report(c, Lifecycle::NotInGraph, None), Due::Nothing);
    }

    /// UF2: a staged object takes the place of the object of a component that has stopped.
    pub(crate) fn switches(&mut self, c: ComponentId, keeps_data: bool) {
        let object = self.new_object(keeps_data);
        assert_eq!(
            self.report(c, Lifecycle::AtRest, Some(object)),
            Due::Nothing
        );
    }

    // ---- The data

    fn outputs(&self, c: ComponentId, change: u64) -> Vec<Output<u64>> {
        let ports = self.flow.flow().graph().ports();
        ports
            .filter(|p| p.component == c)
            .map(|p| Output {
                port: p.port,
                payload: change,
            })
            .collect()
    }

    pub(crate) fn push(&mut self, source: ComponentId, change: u64) {
        let outputs = self.outputs(source, change);
        self.flow
            .create(source, change, outputs)
            .expect("the source takes a change");
    }

    pub(crate) fn take(&mut self, c: ComponentId) -> Ticket {
        let next = self.flow.flow().next_to_take(c).expect("a record to take");
        self.flow.take(next).expect("the join takes it")
    }

    /// The component takes all that it may, processes it and sends it on.
    pub(crate) fn finishes(&mut self, c: ComponentId) -> Vec<u64> {
        let mut done = Vec::new();
        loop {
            if self.flow.flow().next_record(c).is_none() {
                if self.flow.flow().next_to_take(c).is_none() {
                    return done;
                }
                self.take(c);
            }
            let next = self.flow.flow().next_record(c).expect("a record");
            let (change, ticket) = (next.record.payload, next.ticket);
            let outputs = self.outputs(c, change);
            self.flow.process(ticket, outputs).expect("one step");
            done.push(change);
        }
    }

    // ---- The questions

    pub(crate) fn state(&self, c: ComponentId) -> &ComponentState {
        &self.flow.flow().world().components[c.0]
    }

    fn switch(&self, c: ComponentId) -> Switch {
        self.flow.switch(c).expect("a component")
    }

    fn doing(&self, c: ComponentId) -> Doing {
        self.flow.flow().doing(c).expect("a component")
    }

    pub(crate) fn place(&self, k: Connection) -> Place {
        let at = self.flow.flow().graph().connections().position(|x| x == k);
        self.flow.flow().world().readings[at.expect("a connection")].place
    }

    pub(crate) fn buffered(&self, c: ComponentId) -> Vec<u64> {
        let mut ports = self.flow.flow().graph().ports();
        let at = ports.position(|p| p.component == c).expect("an OUT port");
        let records = &self.flow.flow().world().buffers[at].records;
        records.iter().map(|record| record.payload).collect()
    }

    fn behind(&self) -> Vec<ComponentId> {
        self.flow.behind().collect()
    }
}

/// `orders`, `big-orders` and `email`, each Running with its starting data.
fn chain(records: usize) -> Host {
    let mut host = Host::of(
        vec![
            definition(&[records]),
            definition(&[records]),
            definition(&[]),
        ],
        &[from(ORDERS, BIG_ORDERS), from(BIG_ORDERS, EMAIL)],
    );
    for c in [ORDERS, BIG_ORDERS, EMAIL] {
        host.begins(c);
    }
    host
}

fn diamond_connections() -> [Connection; 4] {
    [
        from(ORDERS, BIG_ORDERS),
        from(ORDERS, RUSH_ORDERS),
        from(BIG_ORDERS, ALL_ORDERS),
        from(RUSH_ORDERS, ALL_ORDERS),
    ]
}

fn refused(action: Action, reason: Reason) -> Result<(), FlowError> {
    Err(FlowError::Refused { action, reason })
}

// ---- S8: the size of a buffer, in a graph whose components have states

fn records(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("a size that is not zero")
}

#[test]
fn s8_a_component_changes_the_size_of_its_buffer_where_it_can_push() {
    let mut host = Host::of(
        vec![definition(&[1]), definition(&[])],
        &[from(ORDERS, BIG_ORDERS)],
    );
    let port = from(ORDERS, BIG_ORDERS).from;
    let off = refused(Action::Resize, Reason::SwitchedOff);
    assert_eq!(host.flow.resize(port, records(2)), off);
    host.begins(ORDERS);
    host.begins(BIG_ORDERS);
    assert_eq!(host.flow.resize(port, records(2)), Ok(()));
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    assert_eq!(host.buffered(ORDERS), [1, 2]);
    assert_eq!(
        host.flow.resize(port, records(2)),
        refused(Action::Resize, Reason::SameSize)
    );
    host.stops(ORDERS);
    assert_eq!(host.flow.resize(port, records(3)), off);
}

#[test]
fn s8_g9_a_reader_that_a_reduce_moved_off_is_failed_before_anything_else_happens() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    let port = from(ORDERS, BIG_ORDERS).from;
    assert_eq!(host.flow.resize(port, records(1)), Ok(()));
    assert_eq!(host.behind(), [BIG_ORDERS]);
    let not_yet = Err(FlowError::NotFollowed(BIG_ORDERS));
    assert_eq!(host.flow.resize(port, records(2)), not_yet);
    host.is_failed_for_its_error(BIG_ORDERS);
    assert_eq!(host.flow.resize(port, records(2)), Ok(()));
}

// ---- G: the plumbing and the flow together

#[test]
fn g1_data_flows_only_through_a_component_that_is_running() {
    let mut host = Host::of(vec![definition(&[2])], &[]);
    let off = refused(Action::Create, Reason::SwitchedOff);
    assert_eq!(host.flow.create(ORDERS, 1, Vec::new()), off);
    host.build(ORDERS);
    assert_eq!(host.flow.create(ORDERS, 1, Vec::new()), off);
    host.runs(ORDERS);
    assert_eq!(host.flow.create(ORDERS, 1, Vec::new()), Ok(()));
    host.stops(ORDERS);
    assert_eq!(host.flow.create(ORDERS, 2, Vec::new()), off);
}

#[test]
fn g1_a_component_that_leaves_running_in_any_way_ceases_at_once() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    let ticket = host.take(BIG_ORDERS);
    // A pause: the component is neither Running nor Stopping.
    assert_eq!(host.goes(BIG_ORDERS, Lifecycle::AtRest), Due::Nothing);
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
    assert_eq!(
        host.flow.process(ticket, Vec::new()),
        Err(FlowError::StaleTicket(ticket))
    );
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
}

#[test]
fn g2_a_reader_waits_for_a_sender_that_stopped_and_goes_on_by_itself() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.stops(ORDERS);
    // `big-orders` finishes what was logged before, and then waits. It is still Running.
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    host.flow.hold(BIG_ORDERS).expect("it waits");
    let joint = *host.flow.joint(BIG_ORDERS).expect("a component");
    assert_eq!(
        (joint.lifecycle, host.doing(BIG_ORDERS)),
        (Lifecycle::Running, Doing::Waits)
    );
    assert!(host.behind().is_empty());
    host.runs(ORDERS);
    assert_eq!(host.doing(BIG_ORDERS), Doing::Processes);
    host.push(ORDERS, 2);
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
}

#[test]
fn g2_a_reader_can_be_running_before_its_sender_is_built() {
    let mut host = Host::of(
        vec![definition(&[2]), definition(&[])],
        &[from(ORDERS, BIG_ORDERS)],
    );
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    assert_eq!(
        host.flow.open_streams(BIG_ORDERS),
        refused(Action::OpenStreams, Reason::SenderHasNoState)
    );
    host.begins(ORDERS);
    host.loads(BIG_ORDERS);
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
}

#[test]
fn g3_a_command_has_its_effect_when_the_component_is_running() {
    let mut host = chain(2);
    host.stops(BIG_ORDERS);
    host.flow
        .command(BIG_ORDERS, Command::Stop)
        .expect("a stop");
    host.runs(BIG_ORDERS);
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
    host.stops(BIG_ORDERS);
    host.flow
        .command(BIG_ORDERS, Command::Start)
        .expect("a start");
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
    host.runs(BIG_ORDERS);
    assert_eq!(host.switch(BIG_ORDERS), Switch::On);
}

#[test]
fn g3_a_stop_a_failure_and_a_new_object_leave_the_switch_as_the_user_set_it() {
    let mut host = chain(2);
    let on = |host: &Host| host.flow.joint(BIG_ORDERS).expect("a component").on;
    host.stops(BIG_ORDERS);
    assert!(on(&host));
    host.runs(BIG_ORDERS);
    host.flow
        .command(BIG_ORDERS, Command::Stop)
        .expect("a stop");
    host.fails(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    host.leaves(BIG_ORDERS);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    assert!(!on(&host));
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
}

#[test]
fn g3_the_user_drains_a_component_that_stays_running() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.flow
        .command(BIG_ORDERS, Command::Drain)
        .expect("a drain");
    host.push(ORDERS, 2);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    host.flow
        .finish_drain(BIG_ORDERS)
        .expect("the drain is over");
    // The report of the same state does not switch it on again.
    host.runs(BIG_ORDERS);
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
    assert_eq!(host.flow.stop_may_return(BIG_ORDERS), Ok(false));
}

#[test]
fn f2_a_stop_ends_a_drain_at_once_and_gives_back_what_was_not_processed() {
    let mut host = chain(4);
    for change in [1, 2, 3] {
        host.push(ORDERS, change);
    }
    let first = host.take(BIG_ORDERS);
    host.flow
        .command(BIG_ORDERS, Command::Drain)
        .expect("a drain");
    host.flow.process(first, Vec::new()).expect("one step");
    let before = host.flow.flow().world().readings.clone();
    let second = host.take(BIG_ORDERS);
    assert_eq!(host.switch(BIG_ORDERS), Switch::Draining);
    host.flow
        .command(BIG_ORDERS, Command::Stop)
        .expect("a stop ends the drain");
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
    assert_eq!(host.flow.behind().count(), 0);
    // It gave back the record that it had read, and its place is as before it.
    assert!(host.state(BIG_ORDERS).inside.is_empty());
    assert_eq!(host.flow.flow().world().readings, before);
    assert!(matches!(
        host.flow.process(second, Vec::new()),
        Err(FlowError::StaleTicket(_))
    ));
    // Nothing drains any more, so a second stop is refused, and so is a drain.
    let there = refused(Action::Command, Reason::SwitchIsThere);
    assert_eq!(host.flow.command(BIG_ORDERS, Command::Stop), there);
    assert_eq!(host.flow.command(BIG_ORDERS, Command::Drain), there);
    host.push(ORDERS, 4);
    host.flow
        .command(BIG_ORDERS, Command::Start)
        .expect("a start");
    assert_eq!(host.finishes(BIG_ORDERS), [2, 3, 4]);
}

/// The drain of a stop of the component goes on (G4), and the command has its
/// effect when the component is Running again.
#[test]
fn g3_g4_a_stop_of_the_switch_does_not_end_the_drain_of_a_stop() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    assert_eq!(host.goes(BIG_ORDERS, DRAIN), Due::Nothing);
    // The second one finds the switch off, and the component still drains.
    for _ in 0..2 {
        host.flow
            .command(BIG_ORDERS, Command::Stop)
            .expect("a stop");
        assert_eq!(host.switch(BIG_ORDERS), Switch::Draining);
        assert_eq!(host.flow.stop_may_return(BIG_ORDERS), Ok(false));
    }
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    host.flow
        .finish_drain(BIG_ORDERS)
        .expect("the drain is over");
    assert_eq!(host.flow.stop_may_return(BIG_ORDERS), Ok(true));
    let there = refused(Action::Command, Reason::SwitchIsThere);
    assert_eq!(host.flow.command(BIG_ORDERS, Command::Stop), there);
    assert_eq!(host.goes(BIG_ORDERS, Lifecycle::AtRest), Due::Nothing);
    host.push(ORDERS, 2);
    host.runs(BIG_ORDERS);
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
    host.flow
        .command(BIG_ORDERS, Command::Start)
        .expect("a start");
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
}

#[test]
fn g3_a_command_that_the_switch_does_not_allow_is_refused() {
    let mut host = chain(2);
    let there = refused(Action::Command, Reason::SwitchIsThere);
    assert_eq!(host.flow.command(EMAIL, Command::Start), there);
    host.flow.command(EMAIL, Command::Stop).expect("a stop");
    let before = host.clone();
    assert_eq!(host.flow.command(EMAIL, Command::Stop), there);
    assert_eq!(host.flow.command(EMAIL, Command::Drain), there);
    assert_eq!(host, before);
    host.leaves(EMAIL);
    assert_eq!(
        host.flow.command(EMAIL, Command::Start),
        Err(FlowError::NotInTheGraph(EMAIL))
    );
}

#[test]
fn g4_a_stop_returns_when_the_drain_is_over() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    let ticket = host.take(BIG_ORDERS);
    assert_eq!(host.goes(BIG_ORDERS, DRAIN), Due::Nothing);
    host.push(ORDERS, 2);
    assert_eq!(host.flow.stop_may_return(BIG_ORDERS), Ok(false));
    // The record that it was evaluating is a part of the drain, and the one that came after is not.
    host.flow.process(ticket, Vec::new()).expect("one step");
    assert!(host.finishes(BIG_ORDERS).is_empty());
    host.flow
        .finish_drain(BIG_ORDERS)
        .expect("the drain is over");
    assert_eq!(host.flow.stop_may_return(BIG_ORDERS), Ok(true));
    assert_eq!(host.goes(BIG_ORDERS, Lifecycle::AtRest), Due::Nothing);
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
}

#[test]
fn g4_a_stop_after_a_failure_ends_the_processing_at_once() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    let ticket = host.take(BIG_ORDERS);
    assert_eq!(host.goes(BIG_ORDERS, ABORT), Due::StopMayReturn);
    assert!(matches!(
        host.flow.process(ticket, Vec::new()),
        Err(FlowError::StaleTicket(_))
    ));
    // It gave back what it had read, and nothing is lost.
    assert_eq!(host.goes(BIG_ORDERS, Lifecycle::AtRest), Due::Nothing);
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
}

#[test]
fn g4_a_failure_during_a_drain_ends_the_drain() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    assert_eq!(host.goes(BIG_ORDERS, DRAIN), Due::Nothing);
    assert_eq!(host.goes(BIG_ORDERS, ABORT), Due::StopMayReturn);
}

#[test]
fn g5_nothing_is_kept_for_a_component_that_is_gone() {
    let mut host = chain(2);
    host.stops(BIG_ORDERS);
    host.push(ORDERS, 1);
    assert_eq!(host.place(from(ORDERS, BIG_ORDERS)), Place::Placed);
    assert_eq!(
        host.report(BIG_ORDERS, Lifecycle::NotInGraph, None),
        Due::Nothing
    );
    assert_eq!(host.place(from(ORDERS, BIG_ORDERS)), Place::None);
    // `orders` goes on past its buffer, and no reader is in error.
    for change in 2..6 {
        host.push(ORDERS, change);
    }
    assert!(host.buffered(ORDERS).is_empty());
    assert_eq!(host.flow.is_in_error(BIG_ORDERS), Ok(false));
}

/// The records that only the gone component had not processed leave at once,
/// before the sender pushes again. A record that another reader needs stays.
#[test]
fn g5_c2_a_buffer_keeps_nothing_for_a_component_that_is_gone() {
    let readers = [from(ORDERS, BIG_ORDERS), from(ORDERS, RUSH_ORDERS)];
    let mut host = Host::of(
        vec![definition(&[4]), definition(&[]), definition(&[])],
        &readers,
    );
    for c in [ORDERS, BIG_ORDERS, RUSH_ORDERS] {
        host.begins(c);
    }
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(RUSH_ORDERS), [1]);
    host.push(ORDERS, 2);
    assert_eq!(host.buffered(ORDERS), [1, 2]);
    host.fails(BIG_ORDERS);
    let _ = host.report(BIG_ORDERS, Lifecycle::NotInGraph, None);
    assert_eq!(host.buffered(ORDERS), [2]);
    host.fails(RUSH_ORDERS);
    let _ = host.report(RUSH_ORDERS, Lifecycle::AtRest, None);
    assert!(host.buffered(ORDERS).is_empty());
}

#[test]
fn g5_a_reader_finishes_the_output_of_a_sender_that_is_gone() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    host.leaves(ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [1, 2]);
    // Its subscriber is stopped with a drain and is Blocked: it keeps its object and its data.
    host.stops(BIG_ORDERS);
    assert_eq!(host.state(BIG_ORDERS).steps, 2);
}

#[test]
fn g6_a_component_that_is_stopped_and_started_goes_on() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.finishes(BIG_ORDERS);
    host.stops(BIG_ORDERS);
    host.push(ORDERS, 2);
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
    assert_eq!(
        (host.state(BIG_ORDERS).epoch, host.state(BIG_ORDERS).steps),
        (1, 2)
    );
}

#[test]
fn g6_a_new_object_begins_again_and_so_does_each_reader() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.finishes(BIG_ORDERS);
    host.leaves(BIG_ORDERS);
    assert_eq!(host.buffered(BIG_ORDERS), [1]);
    host.build(BIG_ORDERS);
    let state = host.state(BIG_ORDERS);
    assert_eq!((state.epoch, state.steps, state.phase), (2, 0, Phase::New));
    assert!(host.flow.joint(BIG_ORDERS).expect("a component").fresh);
    // `email` was still finishing the old output, and stops that. It is not in error.
    assert!(host.buffered(BIG_ORDERS).is_empty());
    assert_eq!(host.place(from(BIG_ORDERS, EMAIL)), Place::Lost);
    assert_eq!(host.flow.is_in_error(EMAIL), Ok(false));
    host.runs(BIG_ORDERS);
    assert!(!host.flow.joint(BIG_ORDERS).expect("a component").fresh);
    host.loads(BIG_ORDERS);
    host.flow.restart(EMAIL).expect("a complete restart");
    host.loads(EMAIL);
    host.push(ORDERS, 2);
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
    assert_eq!(host.finishes(EMAIL), [2]);
}

#[test]
fn g7_a_wait_has_a_component_before_it_that_the_graph_names() {
    let mut host = Host::of(
        vec![
            definition(&[2]),
            definition(&[2]),
            definition(&[2]),
            definition(&[]),
        ],
        &diamond_connections(),
    );
    for c in [ORDERS, BIG_ORDERS, RUSH_ORDERS, ALL_ORDERS] {
        host.begins(c);
    }
    host.flow.command(ORDERS, Command::Stop).expect("a stop");
    for c in [BIG_ORDERS, RUSH_ORDERS, ALL_ORDERS] {
        host.flow.hold(c).expect("it waits");
    }
    // The three wait and are Running, and the only cause is the switch of `orders`.
    let on = |c| {
        let joint = host.flow.joint(c).expect("a component");
        (joint.lifecycle, joint.on)
    };
    assert_eq!(on(ORDERS), (Lifecycle::Running, false));
    assert_eq!(on(ALL_ORDERS), (Lifecycle::Running, true));
    // With the cause fixed, everything goes on by itself.
    host.flow.command(ORDERS, Command::Start).expect("a start");
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    assert_eq!(host.finishes(RUSH_ORDERS), [1]);
    assert_eq!(host.finishes(ALL_ORDERS), [1, 1]);
}

#[test]
fn g8_two_components_that_read_each_other_are_refused() {
    let two = || vec![definition(&[1]), definition(&[1])];
    let there = from(ORDERS, BIG_ORDERS);
    let back = from(BIG_ORDERS, ORDERS);
    assert_eq!(Graph::new(two(), [there, back]), Err(GraphError::Cycle));
    let mut host = Host::of(two(), &[there]);
    let before = host.clone();
    assert_eq!(host.flow.add_connection(back), Err(GraphError::Cycle));
    assert_eq!(host, before);
}

/// `big-orders` is Running, and `orders` has pushed it off a buffer of one record.
fn pushed_off() -> Host {
    let mut host = chain(1);
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    host
}

#[test]
fn g9_a_running_component_that_lost_its_place_is_failed() {
    let mut host = pushed_off();
    assert_eq!(host.behind(), [BIG_ORDERS]);
    // No step of the data and no command comes before that.
    let behind = Err(FlowError::NotFollowed(BIG_ORDERS));
    assert_eq!(host.flow.create(ORDERS, 3, Vec::new()), behind);
    assert_eq!(host.flow.command(EMAIL, Command::Stop), behind);
    host.is_failed_for_its_error(BIG_ORDERS);
    assert!(host.behind().is_empty());
    assert!(
        host.flow
            .joint(BIG_ORDERS)
            .expect("a component")
            .failed_for_its_error
    );
    assert_eq!(host.doing(BIG_ORDERS), Doing::Failed);
    // `orders` goes on.
    host.push(ORDERS, 3);
}

#[test]
fn g9_the_same_report_again_does_not_end_the_error() {
    let mut host = pushed_off();
    assert_eq!(
        host.goes(BIG_ORDERS, Lifecycle::Running),
        Due::FailForItsError
    );
    let report = Report {
        lifecycle: Lifecycle::Running,
        object: host.object(BIG_ORDERS),
    };
    // The graph has not called `stop` yet, and says once more that the component is Running.
    let before = host.clone();
    assert_eq!(
        host.flow.changed(BIG_ORDERS, report),
        Err(FlowError::ImpossibleReport {
            component: BIG_ORDERS,
            fault: ReportFault::RunningAfterStopping,
        })
    );
    assert_eq!(host, before);
}

#[test]
fn g9_a_start_request_ends_the_error_and_the_component_starts_completely() {
    let mut host = pushed_off();
    host.is_failed_for_its_error(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    assert_eq!(host.flow.is_in_error(BIG_ORDERS), Ok(false));
    assert!(
        !host
            .flow
            .joint(BIG_ORDERS)
            .expect("a component")
            .failed_for_its_error
    );
    host.flow.restart(BIG_ORDERS).expect("a complete restart");
    host.loads(BIG_ORDERS);
    host.push(ORDERS, 3);
    assert_eq!(host.finishes(BIG_ORDERS), [3]);
}

#[test]
fn g9_a_component_that_was_pushed_off_while_it_was_stopped_is_failed_first() {
    let mut host = chain(1);
    host.stops(BIG_ORDERS);
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    // It is in error, and the graph has nothing to do before it runs again.
    assert_eq!(host.flow.is_in_error(BIG_ORDERS), Ok(true));
    assert!(host.behind().is_empty());
    host.is_failed_for_its_error(BIG_ORDERS);
    // The second start request ends the error.
    host.runs(BIG_ORDERS);
    host.flow.restart(BIG_ORDERS).expect("a complete restart");
}

#[test]
fn g9_the_error_ends_when_the_object_is_gone() {
    let mut host = pushed_off();
    host.is_failed_for_its_error(BIG_ORDERS);
    assert_eq!(
        host.report(BIG_ORDERS, Lifecycle::AtRest, None),
        Due::Nothing
    );
    assert_eq!(host.flow.is_in_error(BIG_ORDERS), Ok(false));
    assert!(
        !host
            .flow
            .joint(BIG_ORDERS)
            .expect("a component")
            .failed_for_its_error
    );
    host.begins(BIG_ORDERS);
}

/// `orders`, and two readers of it with this way of starting.
fn two_readers(start: Start) -> Host {
    let reader = ComponentDefinition {
        start,
        ..definition(&[])
    };
    let inputs = [from(ORDERS, BIG_ORDERS), from(ORDERS, RUSH_ORDERS)];
    Host::of(vec![definition(&[2]), reader.clone(), reader], &inputs)
}

/// `left` and `right` feed `joined`, which starts empty.
fn empty_join() -> (Host, [ComponentId; 3]) {
    let all = [ComponentId(0), ComponentId(1), ComponentId(2)];
    let [left, right, joined] = all;
    let reader = ComponentDefinition {
        start: Start::Empty,
        ..definition(&[])
    };
    let inputs = [from(left, joined), from(right, joined)];
    let host = Host::of(vec![definition(&[2]), definition(&[2]), reader], &inputs);
    (host, all)
}

impl Host {
    fn awaited(&self, c: ComponentId) -> Vec<ComponentId> {
        let senders = self.flow.senders_without_an_object(c);
        senders.expect("a component").into_iter().collect()
    }

    /// The call is refused because a sender has no object, and changes nothing.
    fn is_held(
        &mut self,
        action: Action,
        call: impl FnOnce(&mut GraphFlow<u64>) -> Result<(), FlowError>,
    ) {
        let before = self.clone();
        let answer = call(&mut self.flow);
        assert_eq!(answer, refused(action, Reason::SenderHasNoObject));
        assert!(!answer.is_err_and(|error| error.waits_for_the_store()));
        assert_eq!(*self, before);
    }
}

#[test]
fn g10_the_first_object_of_a_sender_restarts_no_reader() {
    let mut host = two_readers(Start::Empty);
    let readers = [BIG_ORDERS, RUSH_ORDERS];
    for c in readers {
        host.build(c);
        host.runs(c);
        assert_eq!(host.awaited(c), [ORDERS]);
        host.is_held(Action::Begin, |flow| flow.begin(c));
        assert_eq!(host.place(from(ORDERS, c)), Place::None);
    }
    let before = readers.map(|c| host.state(c).clone());
    host.build(ORDERS);
    // The object is enough: `orders` does not have to run.
    assert_eq!(readers.map(|c| host.state(c).clone()), before);
    for c in readers {
        assert!(host.awaited(c).is_empty());
        host.flow.begin(c).expect("it takes its place");
        assert_eq!(host.place(from(ORDERS, c)), Place::Placed);
        assert_eq!(host.state(c).epoch, 1);
    }
    host.runs(ORDERS);
    host.push(ORDERS, 1);
    for c in readers {
        assert_eq!(host.finishes(c), [1]);
        let restart = host.flow.restart(c);
        assert_eq!(restart, refused(Action::Restart, Reason::HasItsPlace));
    }
}

#[test]
fn g10_a_reader_of_two_senders_waits_until_both_have_an_object() {
    let (mut host, [left, right, joined]) = empty_join();
    host.build(joined);
    host.runs(joined);
    assert_eq!(host.awaited(joined), [left, right]);
    host.begins(right);
    assert_eq!(host.awaited(joined), [left]);
    host.is_held(Action::Begin, |flow| flow.begin(joined));
    // `right` goes on, and the reader gets nothing from it.
    host.push(right, 1);
    assert_eq!(host.flow.flow().next_to_take(joined), None);
    assert_eq!(host.place(from(right, joined)), Place::None);
    host.build(left);
    host.flow.begin(joined).expect("both have an object");
    host.runs(left);
    host.push(right, 2);
    assert_eq!(host.finishes(joined), [2]);
}

/// Two connections from one sender: it is named once.
#[test]
fn g10_g7_a_sender_without_an_object_is_named_once() {
    let reader = ComponentDefinition {
        start: Start::Empty,
        ..definition(&[])
    };
    let first = from(ORDERS, BIG_ORDERS);
    let second = Connection {
        from: PortId {
            component: ORDERS,
            port: 1,
        },
        reader: BIG_ORDERS,
    };
    let mut host = Host::of(vec![definition(&[1, 1]), reader], &[first, second]);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    assert_eq!(host.awaited(BIG_ORDERS), [ORDERS]);
    // A source waits for nobody, and a component that is not there has no answer.
    assert!(host.awaited(ORDERS).is_empty());
    let nobody = ComponentId(9);
    let unknown = host.flow.senders_without_an_object(nobody);
    assert_eq!(unknown, Err(FlowError::UnknownComponent(nobody)));
}

#[test]
fn g10_b2_a_reader_that_loads_from_its_inputs_is_not_held() {
    let mut host = two_readers(Start::FromInputs);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    let no_state = refused(Action::OpenStreams, Reason::SenderHasNoState);
    assert!(host.awaited(BIG_ORDERS).is_empty());
    assert_eq!(host.flow.open_streams(BIG_ORDERS), no_state);
    // An object is not enough for it: the sender gives its state only when it runs.
    host.build(ORDERS);
    assert_eq!(host.flow.open_streams(BIG_ORDERS), no_state);
    host.runs(ORDERS);
    host.flow.open_streams(BIG_ORDERS).expect("its load begins");
    assert_eq!(host.place(from(ORDERS, BIG_ORDERS)), Place::Placed);
    assert!(host.awaited(BIG_ORDERS).is_empty());
    host.flow.finish_load(BIG_ORDERS).expect("its load ends");
}

#[test]
fn g10_b3_a_reader_with_a_provider_loads_and_takes_its_place_later() {
    let mut host = two_readers(Start::FromProvider);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    assert_eq!(host.awaited(BIG_ORDERS), [ORDERS]);
    host.flow.open_streams(BIG_ORDERS).expect("its load begins");
    host.is_held(Action::FinishLoad, |flow| flow.finish_load(BIG_ORDERS));
    assert_eq!(host.state(BIG_ORDERS).phase, Phase::Loading);
    assert_eq!(host.awaited(BIG_ORDERS), [ORDERS]);
    host.build(ORDERS);
    assert_eq!(host.state(BIG_ORDERS).phase, Phase::Loading);
    host.flow.finish_load(BIG_ORDERS).expect("its load ends");
    assert_eq!(host.place(from(ORDERS, BIG_ORDERS)), Place::Placed);
    assert_eq!(host.state(BIG_ORDERS).epoch, 1);
    host.runs(ORDERS);
    host.push(ORDERS, 1);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
}

#[test]
fn g10_g5_a_reader_keeps_its_place_when_the_object_of_its_sender_goes() {
    let mut host = two_readers(Start::Empty);
    host.begins(ORDERS);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    host.flow.begin(BIG_ORDERS).expect("it takes its place");
    host.push(ORDERS, 1);
    host.stops(ORDERS);
    assert_eq!(host.report(ORDERS, Lifecycle::AtRest, None), Due::Nothing);
    let k = from(ORDERS, BIG_ORDERS);
    assert_eq!(host.place(k), Place::Placed);
    assert!(host.awaited(BIG_ORDERS).is_empty());
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    // G6: `orders` lost its data, so its next object restarts the reader.
    host.build(ORDERS);
    assert_eq!(host.place(k), Place::Lost);
    host.flow.restart(BIG_ORDERS).expect("a complete restart");
    host.flow.begin(BIG_ORDERS).expect("it takes its place");
    assert_eq!(host.state(BIG_ORDERS).epoch, 2);
    host.runs(ORDERS);
    host.push(ORDERS, 2);
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
}

#[test]
fn g10_a_sender_that_loses_its_object_first_holds_the_reader_again() {
    let mut host = two_readers(Start::Empty);
    host.build(BIG_ORDERS);
    host.runs(BIG_ORDERS);
    host.build(ORDERS);
    assert!(host.awaited(BIG_ORDERS).is_empty());
    // The object goes before the reader has taken its place.
    assert_eq!(host.report(ORDERS, Lifecycle::AtRest, None), Due::Nothing);
    assert_eq!(host.awaited(BIG_ORDERS), [ORDERS]);
    host.is_held(Action::Begin, |flow| flow.begin(BIG_ORDERS));
    host.build(ORDERS);
    host.flow.begin(BIG_ORDERS).expect("it takes its place");
    assert_eq!(host.state(BIG_ORDERS).epoch, 1);
}

// ---- UF: a change of a host while data flows

#[test]
fn uf1_a_component_drains_for_its_switch() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    assert_eq!(host.goes(BIG_ORDERS, DRAIN), Due::Nothing);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    host.flow
        .finish_drain(BIG_ORDERS)
        .expect("the drain is over");
    assert_eq!(host.flow.stop_may_return(BIG_ORDERS), Ok(true));
    host.switches(BIG_ORDERS, true);
    assert_eq!(host.switch(BIG_ORDERS), Switch::Off);
}

#[test]
fn uf2_a_component_that_keeps_its_data_goes_on_with_its_new_object() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.finishes(BIG_ORDERS);
    host.stops(BIG_ORDERS);
    host.push(ORDERS, 2);
    let before = host.flow.flow().clone();
    host.switches(BIG_ORDERS, true);
    assert_eq!(host.flow.flow(), &before);
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [2]);
    assert_eq!(
        (host.state(BIG_ORDERS).epoch, host.state(BIG_ORDERS).steps),
        (1, 2)
    );
    // `email` did not lose its place.
    assert_eq!(host.finishes(EMAIL), [1, 2]);
}

#[test]
fn uf2_any_other_component_begins_again_at_the_switch_and_at_the_switch_back() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    host.finishes(BIG_ORDERS);
    let old = host.object(BIG_ORDERS);
    host.stops(BIG_ORDERS);
    host.push(ORDERS, 2);
    host.switches(BIG_ORDERS, false);
    assert_eq!(
        (host.state(BIG_ORDERS).epoch, host.state(BIG_ORDERS).steps),
        (2, 0)
    );
    // The old object gave up its position, and `email` restarts completely.
    assert_eq!(host.place(from(ORDERS, BIG_ORDERS)), Place::None);
    assert!(host.buffered(ORDERS).is_empty());
    assert_eq!(host.place(from(BIG_ORDERS, EMAIL)), Place::Lost);
    host.runs(BIG_ORDERS);
    host.stops(BIG_ORDERS);
    // The change is put back, and the old object is in its place again.
    assert_eq!(
        host.report(BIG_ORDERS, Lifecycle::AtRest, old),
        Due::Nothing
    );
    assert_eq!(host.state(BIG_ORDERS).epoch, 3);
}

#[test]
fn uf2_an_object_after_none_begins_again_whatever_it_answers() {
    let mut host = chain(2);
    host.leaves(BIG_ORDERS);
    host.switches(BIG_ORDERS, true);
    assert_eq!(host.state(BIG_ORDERS).epoch, 2);
}

#[test]
fn uf3_only_the_object_of_the_component_takes_part() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    // While another object is staged, the graph reports the old one, which goes on.
    let staged = host.new_object(false);
    host.runs(BIG_ORDERS);
    assert_eq!(host.finishes(BIG_ORDERS), [1]);
    // An object that has not taken its place cannot be the one that runs.
    let before = host.clone();
    let report = Report {
        lifecycle: Lifecycle::Running,
        object: Some(staged),
    };
    assert_eq!(
        host.flow.changed(BIG_ORDERS, report),
        Err(FlowError::ImpossibleReport {
            component: BIG_ORDERS,
            fault: ReportFault::StartedWithANewObject,
        })
    );
    assert_eq!(host, before);
}

#[test]
fn uf4_an_update_on_the_same_object_changes_nothing() {
    let mut host = chain(2);
    host.push(ORDERS, 1);
    let ticket = host.take(BIG_ORDERS);
    let before = host.clone();
    // The settings are new, and the object is the same.
    host.runs(BIG_ORDERS);
    assert_eq!(host, before);
    host.flow.process(ticket, Vec::new()).expect("one step");
}

#[test]
fn uf5_a_new_object_that_keeps_the_data_keeps_the_error() {
    let mut host = chain(1);
    // `big-orders` is stopped for its switch, and `orders` goes on past its buffer.
    host.stops(BIG_ORDERS);
    host.push(ORDERS, 1);
    host.push(ORDERS, 2);
    host.switches(BIG_ORDERS, true);
    host.is_failed_for_its_error(BIG_ORDERS);
    // One more object that keeps the data: the failure went with the old object, and the error stays.
    host.switches(BIG_ORDERS, true);
    assert!(
        !host
            .flow
            .joint(BIG_ORDERS)
            .expect("a component")
            .failed_for_its_error
    );
    host.is_failed_for_its_error(BIG_ORDERS);
}

#[test]
fn uf5_the_error_ends_when_a_new_object_begins_again() {
    let mut host = pushed_off();
    host.is_failed_for_its_error(BIG_ORDERS);
    host.switches(BIG_ORDERS, false);
    assert_eq!(host.flow.is_in_error(BIG_ORDERS), Ok(false));
    host.runs(BIG_ORDERS);
    host.loads(BIG_ORDERS);
    host.push(ORDERS, 3);
    assert_eq!(host.finishes(BIG_ORDERS), [3]);
}

// ---- What a report cannot say

#[test]
fn a_report_that_no_state_of_the_design_allows_is_refused_and_changes_nothing() {
    let host = chain(2);
    let object = host.object(BIG_ORDERS);
    let faults = [
        (
            Lifecycle::NotInGraph,
            object,
            ReportFault::ObjectOutsideTheGraph,
        ),
        (
            Lifecycle::Running,
            None,
            ReportFault::StartedWithoutAnObject,
        ),
        (DRAIN, None, ReportFault::StartedWithoutAnObject),
    ];
    for (lifecycle, object, fault) in faults {
        let mut copy = host.clone();
        let answer = copy.flow.changed(BIG_ORDERS, Report { lifecycle, object });
        let component = BIG_ORDERS;
        assert_eq!(
            answer,
            Err(FlowError::ImpossibleReport { component, fault })
        );
        assert_eq!(copy, host);
    }
}

/// How long the host of the flow may wait before it gives the join its ticks.
#[test]
fn c5_the_ticks_that_are_left_of_a_window_can_be_asked_for() {
    let source = definition(&[2]);
    let reader = ComponentDefinition {
        start: Start::Empty,
        window: 2,
        ..definition(&[])
    };
    let (left, right, joined) = (ComponentId(0), ComponentId(1), ComponentId(2));
    let inputs = [from(left, joined), from(right, joined)];
    let mut host = Host::of(vec![source.clone(), source, reader], &inputs);
    for c in [left, right, joined] {
        host.build(c);
        host.runs(c);
    }
    host.flow.begin(joined).expect("it starts empty");
    assert_eq!(host.flow.window_left(joined), Ok(None));
    host.push(right, 20);
    assert_eq!(host.flow.window_left(joined), Ok(Some(2)));
    assert_eq!(host.flow.window_left(right), Ok(None));
    host.flow.tick().expect("a join waits");
    assert_eq!(host.flow.window_left(joined), Ok(Some(1)));
    host.flow.tick().expect("a join waits");
    // The window is over, so the join takes the record now.
    assert_eq!(host.flow.window_left(joined), Ok(None));
    assert_eq!(host.flow.flow().next_to_take(joined), Some(inputs[1]));
    let nobody = ComponentId(9);
    let unknown = host.flow.window_left(nobody);
    assert_eq!(unknown, Err(FlowError::UnknownComponent(nobody)));
}
