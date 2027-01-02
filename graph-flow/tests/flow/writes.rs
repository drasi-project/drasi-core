// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How a write leaves the flow and is answered, on the crate itself: the
//! caller takes it, and says later that the store has it or that the store
//! failed. The name of a test begins with its rule.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::sync::Arc;

use drasi_graph_flow::{
    Action, Command, ComponentDefinition, ComponentId, Connection, Due, Flow, FlowError, Graph,
    GraphFlow, Lifecycle, Logged, Logging, Object, Output, Part, Place, Reason, Report, Start,
    Stored, Ticket, Write,
};

use crate::states::{definition, from, ABORT};
use crate::store::{store_next, MemoryStore};

/// What the caller puts into a write in these tests.
type State = &'static str;
type LoggedFlow = Flow<u64, Logged<u64, State>>;
type Outcome = Result<(), FlowError>;

/// `orders` feeds `big-orders`, which feeds `email`, a reaction.
const ORDERS: ComponentId = ComponentId(0);
const BIG_ORDERS: ComponentId = ComponentId(1);
const EMAIL: ComponentId = ComponentId(2);

fn records(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("a size that is not zero")
}

/// The flow with its store. The test takes and answers each write.
struct Host {
    flow: LoggedFlow,
    store: MemoryStore<u64, State>,
}

impl Host {
    fn of(components: Vec<ComponentDefinition>, links: &[Connection], ahead: usize) -> Self {
        let graph = Graph::new(components, links.iter().copied()).expect("a graph");
        let logging = Logging {
            ahead,
            reactions: BTreeSet::from([EMAIL]),
        };
        let store = MemoryStore::default();
        let flow = Flow::logged(graph, logging, store.stored(), 0).expect("a logged graph");
        let mut host = Self { flow, store };
        host.stores();
        host
    }

    /// The chain. `big-orders` has its starting data, and `email` has not started.
    fn new(buffer: usize, ahead: usize) -> Self {
        Self::with_email(buffer, ahead, Start::FromInputs)
    }

    fn with_email(buffer: usize, ahead: usize, start: Start) -> Self {
        let email = ComponentDefinition {
            start,
            ..definition(&[])
        };
        let components = vec![definition(&[buffer]), definition(&[buffer]), email];
        let links = [from(ORDERS, BIG_ORDERS), from(BIG_ORDERS, EMAIL)];
        let mut host = Self::of(components, &links, ahead);
        host.loads(BIG_ORDERS);
        host
    }

    /// The chain with all of its starting data, all of it stored.
    fn running(buffer: usize, ahead: usize) -> Self {
        let mut host = Self::new(buffer, ahead);
        host.loads(EMAIL);
        host
    }

    fn loads(&mut self, c: ComponentId) {
        self.does(|flow| flow.open_streams(c));
        self.does(|flow| flow.finish_load(c));
    }

    /// The oldest step reaches the store, which answers.
    fn stores(&mut self) {
        store_next(&mut self.flow, &mut self.store).expect("the store takes it");
    }

    /// An action, and all that is on the line reaches the store.
    fn does<R>(&mut self, action: impl FnOnce(&mut LoggedFlow) -> Result<R, FlowError>) -> R {
        let answer = action(&mut self.flow).expect("the action happens");
        while self.flow.log().line().len() > 0 {
            self.stores();
        }
        answer
    }

    fn takes_a_write(&mut self) -> Arc<Write<u64, State>> {
        self.flow.next_write().expect("a write for the store")
    }

    fn crashes(&mut self) {
        self.flow.crash(self.store.stored()).expect("a crash");
        self.stores();
    }

    /// How many changes `orders` has made: here, and as the store has it.
    fn made(&self) -> (u64, u64) {
        let stored = &self.store.stored().components[&ORDERS];
        (self.flow.world().components[0].made, stored.made)
    }
}

fn push(flow: &mut LoggedFlow, change: u64) -> Outcome {
    let sent = Output {
        port: 0,
        payload: change,
    };
    flow.create(ORDERS, change, vec![sent])
}

fn take(flow: &mut LoggedFlow, c: ComponentId) -> Result<Ticket, FlowError> {
    flow.take(from(ComponentId(c.0 - 1), c))
}

/// `big-orders` processes the record that it took, and sends it on.
fn process(flow: &mut LoggedFlow) -> Outcome {
    let next = flow.next_record(BIG_ORDERS).expect("a record to process");
    let sent = Output {
        port: 0,
        payload: next.record.payload,
    };
    let ticket = next.ticket;
    flow.process(ticket, vec![sent])
}

fn refused(action: Action, reason: Reason) -> Outcome {
    Err(FlowError::Refused { action, reason })
}

// ---- L1: the write and its two answers

#[test]
fn l1_the_flow_counts_on_a_write_only_when_the_store_has_answered() {
    let mut host = Host::running(2, 2);
    push(&mut host.flow, 1).expect("a push");
    assert!(!host.flow.log().write_is_out());
    let write = host.takes_a_write();
    assert!(host.flow.log().write_is_out());
    // It is a step that the store does not have, however far the store is with it.
    assert!(host.store.write(&write));
    assert_eq!(host.flow.log().line().len(), 1);
    let not_yet = refused(Action::Accept, Reason::NothingToAccept);
    assert_eq!(host.flow.accept(ORDERS), not_yet);
    host.flow.store(write.number).expect("the store has it");
    assert!(!host.flow.log().write_is_out());
    assert_eq!(host.flow.log().line().len(), 0);
    assert_eq!(host.flow.accept(ORDERS), Ok(()));
    assert_eq!(host.flow.next_write(), None);
}

#[test]
fn l1_each_write_is_given_out_once_and_in_order() {
    let mut host = Host::running(3, 3);
    push(&mut host.flow, 1).expect("a push");
    push(&mut host.flow, 2).expect("a push");
    let mut out = vec![host.takes_a_write(), host.takes_a_write()];
    assert_eq!(host.flow.next_write(), None);
    // The flow goes on meanwhile, and its step is the next one.
    push(&mut host.flow, 3).expect("a push");
    out.push(host.takes_a_write());
    assert_eq!(host.flow.next_write(), None);
    let sent = out.iter().map(|write| write.buffers[0].records[0].payload);
    assert!(sent.eq([1, 2, 3]));

    // Each has its own answer, and the oldest one the first.
    let too_early = refused(Action::Store, Reason::NotTheWriteThatIsOut);
    let nothing = refused(Action::Accept, Reason::NothingToAccept);
    while let [first, later @ ..] = &out[..] {
        for write in later {
            assert_eq!(host.flow.store(write.number), too_early);
        }
        assert_eq!(host.flow.accept(ORDERS), nothing);
        assert_eq!(host.flow.store(first.number), Ok(()));
        assert_eq!(host.flow.accept(ORDERS), Ok(()));
        assert_eq!(host.flow.log().line().len(), later.len());
        assert_eq!(host.flow.log().write_is_out(), !later.is_empty());
        out.remove(0);
    }
}

#[test]
fn l1_an_answer_for_a_write_that_is_not_out_is_refused() {
    let mut host = Host::running(2, 2);
    let none = refused(Action::Store, Reason::NothingToStore);
    assert_eq!(host.flow.store(1), none);
    push(&mut host.flow, 1).expect("a push");
    let number = host.flow.log().line().next().expect("one step").number;
    let not_that_one = refused(Action::Store, Reason::NotTheWriteThatIsOut);
    // It was not given out yet.
    assert_eq!(host.flow.store(number), not_that_one);
    assert_eq!(host.takes_a_write().number, number);
    for other in [number - 1, number + 1] {
        assert_eq!(host.flow.store(other), not_that_one);
        assert_eq!(host.flow.store_failed(other), not_that_one);
    }
    assert!(!host.flow.log().has_failed());
    assert_eq!(host.flow.store(number), Ok(()));
    assert_eq!(host.flow.store(number), none);
}

#[test]
fn l1_the_writes_of_two_components_leave_in_the_order_of_their_steps() {
    let mut host = Host::running(4, 4);
    push(&mut host.flow, 1).expect("a push");
    take(&mut host.flow, BIG_ORDERS).expect("a record");
    process(&mut host.flow).expect("one step");
    push(&mut host.flow, 2).expect("a push");
    take(&mut host.flow, BIG_ORDERS).expect("a record");
    process(&mut host.flow).expect("one step");
    let mut seen = Vec::new();
    while let Some(write) = host.flow.next_write() {
        let [(component, state)] = write.components[..] else {
            panic!("one component took the step");
        };
        seen.push((component, state.steps));
        host.flow.store(write.number).expect("the store has it");
    }
    assert_eq!(
        seen,
        [(ORDERS, 1), (BIG_ORDERS, 1), (ORDERS, 2), (BIG_ORDERS, 2)]
    );
}

#[test]
fn l1_when_the_store_failed_nothing_goes_on_until_a_crash() {
    // It can fail at each write that is out.
    for fails in [0, 1] {
        let mut host = Host::running(3, 3);
        push(&mut host.flow, 1).expect("a push");
        push(&mut host.flow, 2).expect("a push");
        let out = [host.takes_a_write(), host.takes_a_write()].map(|write| write.number);
        host.flow.store_failed(out[fails]).expect("the answer");
        let failed = Err(FlowError::StoreFailed);
        assert_eq!(push(&mut host.flow, 3), failed);
        assert_eq!(take(&mut host.flow, BIG_ORDERS).map(|_| ()), failed);
        assert_eq!(host.flow.accept(ORDERS), failed);
        for number in out {
            assert_eq!(host.flow.store(number), failed);
        }
        assert_eq!(host.flow.next_write(), None);
        host.crashes();
        assert_eq!(host.made(), (0, 0));
        host.does(|flow| push(flow, 1));
        assert_eq!(host.made(), (1, 1));
    }
}

// ---- L1: the part of a write that is the caller's

#[test]
fn l1_the_part_of_the_caller_comes_back_with_its_write_and_after_a_crash() {
    let mut host = Host::running(3, 3);
    let (answer, left) = host.flow.with_part("one order", |flow| push(flow, 1));
    assert_eq!((answer, left), (Ok(()), None));
    take(&mut host.flow, BIG_ORDERS).expect("a record");
    let (answer, left) = host.flow.with_part("one big order", process);
    assert_eq!((answer, left), (Ok(()), None));
    push(&mut host.flow, 2).expect("a push without a part");
    let part = |component, value| Part {
        component,
        epoch: 0,
        step: 1,
        value,
    };
    let orders = part(ORDERS, "one order");
    let big_orders = part(BIG_ORDERS, "one big order");
    let parts: Vec<_> = host.flow.log().line().map(|w| w.part.clone()).collect();
    assert_eq!(
        parts,
        [Some(orders.clone()), Some(big_orders.clone()), None]
    );
    let first = host.takes_a_write();
    assert_eq!(first.part, Some(orders.clone()));
    // The process ends before the store has that write. Then it ends after two writes.
    let mut never_stored = Host::running(3, 3);
    never_stored.flow = host.flow.clone();
    never_stored.crashes();
    assert!(never_stored.store.stored().parts.is_empty());
    for write in [first, host.takes_a_write()] {
        assert!(host.store.write(&write));
        host.flow.store(write.number).expect("the store has it");
    }
    host.crashes();
    let parts = &host.store.stored().parts;
    assert_eq!(
        parts.values().collect::<Vec<_>>(),
        [&orders, &big_orders],
        "each with its component and its step"
    );
}

fn first_of(flow: &LoggedFlow) -> Write<u64, State> {
    flow.log().line().next().expect("a step").clone()
}

#[test]
fn l1_a_refused_step_leaves_nothing_of_the_part_and_gives_it_back() {
    let mut host = Host::running(3, 1);
    push(&mut host.flow, 1).expect("a push that fills the line");
    let before = host.flow.clone();
    let (answer, left) = host.flow.with_part("two orders", |flow| push(flow, 2));
    assert_eq!(answer, refused(Action::Create, Reason::LineIsFull));
    assert_eq!(left, Some("two orders"));
    assert_eq!(host.flow, before);
    // A14: a step that is not stored has no write that could take it.
    let (answer, left) = host
        .flow
        .with_part("a record is read", |flow| take(flow, BIG_ORDERS));
    assert!(answer.is_ok());
    assert_eq!(left, Some("a record is read"));
    host.stores();
    push(&mut host.flow, 2).expect("a push");
    assert_eq!(host.takes_a_write().part, None);
}

/// The epoch and the step say which data the part belongs to.
#[test]
fn l1_a6_the_part_of_a_complete_restart_has_the_new_epoch() {
    let mut host = Host::running(1, 0);
    host.does(|flow| push(flow, 1));
    take(&mut host.flow, BIG_ORDERS).expect("a record");
    host.does(process);
    for change in [2, 3] {
        host.does(|flow| push(flow, change));
    }
    host.does(|flow| flow.start_again(BIG_ORDERS));
    let (answer, left) = host
        .flow
        .with_part("empty", |flow| flow.restart(BIG_ORDERS));
    assert_eq!((answer, left), (Ok(()), None));
    host.stores();
    let part = &host.store.stored().parts[&BIG_ORDERS];
    assert_eq!((part.epoch, part.step, part.value), (1, 0, "empty"));
}

// ---- L2: how far ahead

#[test]
fn l2_at_zero_the_next_step_waits_until_the_store_has_the_first() {
    let mut host = Host::running(3, 0);
    push(&mut host.flow, 1).expect("a push");
    assert!(host.flow.is_in_an_action());
    // The graph has the step, and the store has not.
    assert_eq!(host.made(), (1, 0));
    let waits = refused(Action::Create, Reason::LineIsFull);
    assert_eq!(push(&mut host.flow, 2), waits);
    let write = host.takes_a_write();
    // The same while the store works on it.
    assert_eq!(push(&mut host.flow, 2), waits);
    assert!(host.store.write(&write));
    host.flow.store(write.number).expect("the store has it");
    assert!(!host.flow.is_in_an_action());
    assert_eq!(host.made(), (1, 1));
    push(&mut host.flow, 2).expect("the next push");
}

#[test]
fn l2_two_steps_ahead_a_write_that_is_out_is_one_of_the_two() {
    let mut host = Host::running(4, 2);
    push(&mut host.flow, 1).expect("one step ahead");
    let first = host.takes_a_write();
    push(&mut host.flow, 2).expect("two steps ahead");
    assert!(!host.flow.is_in_an_action());
    let waits = refused(Action::Create, Reason::LineIsFull);
    assert_eq!(push(&mut host.flow, 3), waits);
    // A14: what is not stored goes on.
    take(&mut host.flow, BIG_ORDERS).expect("a record");
    host.flow.store(first.number).expect("the store has it");
    push(&mut host.flow, 3).expect("there is room for one step");
    assert_eq!(push(&mut host.flow, 4), waits);
}

/// The graph as it begins is the first write, however far ahead the graph may be.
#[test]
fn l2_nothing_happens_before_the_store_has_the_graph_at_first() {
    let graph = Graph::new(vec![definition(&[2])], []).expect("a graph");
    let logging = Logging {
        ahead: 4,
        reactions: BTreeSet::new(),
    };
    let mut flow: LoggedFlow =
        Flow::logged(graph, logging, &Stored::default(), 0).expect("a logged graph");
    assert!(flow.is_in_an_action());
    let waits = refused(Action::Create, Reason::LineIsFull);
    assert_eq!(push(&mut flow, 1), waits);
    let write = flow.next_write().expect("the graph at first");
    assert_eq!((write.number, write.components.len()), (1, 1));
    flow.store(write.number).expect("the store has it");
    push(&mut flow, 1).expect("a push");
}

/// A graph in which the action can happen, and the call of it.
fn ready_for(action: Action) -> (Host, fn(&mut LoggedFlow) -> Outcome) {
    let mut host = match action {
        Action::Begin => Host::with_email(1, 0, Start::Empty),
        Action::OpenStreams | Action::FinishLoad => Host::new(1, 0),
        Action::Tick => {
            // The join of `email` waits its window for the second source.
            let joined = ComponentDefinition {
                window: 2,
                ..definition(&[])
            };
            let links = [from(ORDERS, EMAIL), from(ComponentId(1), EMAIL)];
            let sources = [definition(&[1]), definition(&[1])];
            let components = sources.into_iter().chain([joined]).collect();
            let mut host = Host::of(components, &links, 0);
            host.loads(EMAIL);
            host
        }
        _ => Host::running(1, 0),
    };
    let call: fn(&mut LoggedFlow) -> Outcome = match action {
        Action::Create => |flow| push(flow, 9),
        Action::Take => |flow| take(flow, BIG_ORDERS).map(|_| ()),
        Action::Process => process,
        Action::Hold => |flow| flow.hold(EMAIL),
        Action::Begin => |flow| flow.begin(EMAIL),
        Action::OpenStreams => |flow| flow.open_streams(EMAIL),
        Action::FinishLoad => |flow| flow.finish_load(EMAIL),
        Action::Restart => |flow| flow.restart(BIG_ORDERS),
        Action::FinishDrain => |flow| flow.finish_drain(BIG_ORDERS),
        Action::Recover => |flow| flow.recover(BIG_ORDERS),
        Action::Tick => |flow| flow.tick(),
        Action::Command => |flow| flow.command(EMAIL, Command::Stop),
        Action::Failure => |flow| flow.failure(EMAIL),
        Action::StartAgain => |flow| flow.start_again(BIG_ORDERS),
        Action::Resize => |flow| flow.resize(from(BIG_ORDERS, EMAIL).from, records(5)),
        Action::Accept => |flow| flow.accept(ORDERS),
        Action::RestartProcess | Action::Store | Action::Crash => {
            panic!("{action:?} is not refused in the middle of an action")
        }
    };
    match action {
        Action::Take | Action::Tick | Action::Accept => host.does(|flow| push(flow, 1)),
        Action::Process => {
            host.does(|flow| push(flow, 1));
            host.does(|flow| take(flow, BIG_ORDERS));
        }
        Action::Hold | Action::Recover => host.does(|flow| flow.failure(BIG_ORDERS)),
        Action::FinishLoad => host.does(|flow| flow.open_streams(EMAIL)),
        Action::StartAgain | Action::Restart => {
            host.does(|flow| push(flow, 1));
            host.does(|flow| push(flow, 2));
            if action == Action::Restart {
                host.does(|flow| flow.start_again(BIG_ORDERS));
            }
        }
        Action::FinishDrain => {
            host.does(|flow| push(flow, 1));
            host.does(|flow| flow.command(BIG_ORDERS, Command::Drain));
            host.does(|flow| take(flow, BIG_ORDERS));
            host.does(process);
        }
        _ => {}
    }
    (host, call)
}

/// The model stores a step in the action itself at zero, so no action comes
/// between the two: neither one that is stored nor one that is not.
#[test]
fn l2_at_zero_every_action_waits_between_a_step_and_its_answer() {
    let goes_on = [Action::Store, Action::Crash];
    let actions = Action::LOGGED.iter().filter(|a| !goes_on.contains(a));
    let mut tried = 0;
    for action in actions.copied() {
        let (mut host, call) = ready_for(action);
        assert_eq!(
            call(&mut host.flow.clone()),
            Ok(()),
            "{action:?} can happen"
        );
        // A step that leaves `action` possible.
        let port = from(ORDERS, BIG_ORDERS).from;
        let step = host.flow.resize(port, records(7));
        step.expect("a larger buffer");
        for taken in [false, true] {
            if taken {
                host.takes_a_write();
            }
            let before = host.flow.clone();
            let answer = call(&mut host.flow);
            assert_eq!(answer, refused(action, Reason::LineIsFull), "{action:?}");
            assert!(answer.is_err_and(|error| error.waits_for_the_store()));
            assert_eq!(host.flow, before, "{action:?} changes nothing");
        }
        assert_eq!(host.flow.next_to_take(BIG_ORDERS), None);
        assert!(host.flow.tick_by(1).is_err());
        let number = first_of(&host.flow).number;
        host.flow.store(number).expect("the store has it");
        assert_eq!(call(&mut host.flow), Ok(()), "{action:?} after the answer");
        tried += 1;
    }
    assert_eq!(tried, Action::LOGGED.len() - 2);
}

// ---- L4: a crash

#[test]
fn l4_a_step_at_zero_whose_write_failed_is_not_there_after_the_crash() {
    let mut host = Host::running(3, 0);
    host.does(|flow| push(flow, 1));
    push(&mut host.flow, 2).expect("a push");
    let write = host.takes_a_write();
    host.flow.store_failed(write.number).expect("the answer");
    let failed = Err(FlowError::StoreFailed);
    assert_eq!(push(&mut host.flow, 3), failed);
    assert_eq!(host.flow.failure(EMAIL), failed);
    assert_eq!(host.flow.accept(ORDERS), failed);
    // The step that the store does not have is still in the graph, and the flow says so.
    assert!(host.flow.is_in_an_action());
    assert_eq!(host.made(), (2, 1));
    host.crashes();
    assert!(!host.flow.is_in_an_action());
    assert_eq!(host.made(), (1, 1));
    assert_eq!(host.flow.world().buffers[0].records.len(), 1);
    host.does(|flow| push(flow, 2));
    assert_eq!(host.made(), (2, 2));
}

/// The caller had taken a write and not answered. Whether the store got it is
/// what the store says, and never the answer that comes too late.
#[test]
fn l4_a_write_that_was_out_at_a_crash_is_there_only_when_the_store_has_it() {
    for ahead in [0, 2] {
        for store_got_it in [false, true] {
            let mut host = Host::running(3, ahead);
            let (answer, _) = host.flow.with_part("one order", |flow| push(flow, 1));
            answer.expect("a push");
            let write = host.takes_a_write();
            if store_got_it {
                assert!(host.store.write(&write));
            }
            host.flow.crash(host.store.stored()).expect("a crash");
            let made = u64::from(store_got_it);
            assert_eq!(host.made(), (made, made));
            assert_eq!(host.store.stored().parts.len(), usize::from(store_got_it));
            // Nothing is out, and the late answer counts for no write.
            assert!(!host.flow.log().write_is_out());
            let late = refused(Action::Store, Reason::NotTheWriteThatIsOut);
            assert_eq!(host.flow.store(write.number), late);
            assert_eq!(host.flow.store_failed(write.number), late);
            let next = host.takes_a_write();
            assert!(next.number > write.number);
            assert_eq!(host.flow.store(write.number), late);
            // The graph as it wakes up is that write, and nothing happens before it is stored.
            let waits = refused(Action::Create, Reason::LineIsFull);
            assert_eq!(push(&mut host.flow, 2), waits);
            assert!(host.store.write(&next));
            host.flow.store(next.number).expect("the store has it");
            host.does(|flow| push(flow, 2));
            assert_eq!(host.made(), (made + 1, made + 1));
        }
    }
}

/// The store has got the first ones of the writes that were out, and no other.
#[test]
fn l4_a_crash_goes_on_from_any_write_that_was_out() {
    for has in 0..=3 {
        let mut host = Host::running(3, 3);
        for change in 1..=3 {
            push(&mut host.flow, change).expect("a push");
        }
        let out = [(); 3].map(|()| host.takes_a_write());
        for write in &out[..has] {
            assert!(host.store.write(write));
        }
        host.flow.crash(host.store.stored()).expect("a crash");
        let made = u64::try_from(has).expect("a count");
        assert_eq!(host.made(), (made, made));
        assert!(!host.flow.log().write_is_out());
        let late = refused(Action::Store, Reason::NotTheWriteThatIsOut);
        for write in &out {
            assert_eq!(host.flow.store(write.number), late);
        }
        host.stores();
        host.does(|flow| push(flow, made + 1));
        assert_eq!(host.made(), (made + 1, made + 1));
    }
}

#[test]
fn l4_a_crash_with_a_store_that_has_not_the_whole_graph_goes_nowhere() {
    let mut host = Host::running(3, 2);
    let failed = Err(FlowError::StoreFailed);
    assert_eq!(host.flow.crash(&Stored::default()), failed);
    assert_eq!(push(&mut host.flow, 1), failed);
    assert_eq!(host.flow.next_write(), None);
    host.crashes();
    host.does(|flow| push(flow, 1));
}

// ---- LG1, LG3: the states of the components

type Joined = GraphFlow<u64, Logged<u64, State>>;

/// `orders` feeds `email`, and both run. Every step is stored as it happens.
struct Graphs {
    flow: Joined,
    store: MemoryStore<u64, State>,
}

/// The reaction of this graph.
const MAIL: ComponentId = ComponentId(1);

fn says(lifecycle: Lifecycle, number: u64) -> Report {
    Report {
        lifecycle,
        object: Some(Object {
            number,
            keeps_data: false,
        }),
    }
}

impl Graphs {
    fn running() -> Self {
        let components = vec![definition(&[3]), definition(&[])];
        let graph = Graph::new(components, [from(ORDERS, MAIL)]).expect("a graph");
        let logging = Logging {
            ahead: 0,
            reactions: BTreeSet::from([MAIL]),
        };
        let store = MemoryStore::default();
        let flow = GraphFlow::logged(graph, logging, store.stored(), 0, &BTreeSet::new())
            .expect("a logged graph");
        let mut graphs = Self { flow, store };
        graphs.stores();
        for (c, number) in [(ORDERS, 1), (MAIL, 2)] {
            for lifecycle in [Lifecycle::AtRest, Lifecycle::Running] {
                assert_eq!(graphs.hears(c, says(lifecycle, number)), Due::Nothing);
            }
        }
        graphs.flow.open_streams(MAIL).expect("the load begins");
        graphs.flow.finish_load(MAIL).expect("the load");
        graphs.stores();
        graphs
    }

    fn stores(&mut self) {
        store_next(&mut self.flow, &mut self.store).expect("the store takes it");
    }

    /// The graph calls again after each answer of the store, as `changed` asks for.
    fn hears(&mut self, c: ComponentId, report: Report) -> Due {
        loop {
            let answer = self.flow.changed(c, report);
            if self.flow.flow().is_in_an_action() {
                self.stores();
            }
            match answer {
                Err(error) if error.waits_for_the_store() => {}
                answer => return answer.expect("the flow follows it"),
            }
        }
    }
}

#[test]
fn lg1_at_zero_a_stop_returns_only_when_the_store_has_the_end_of_the_flow() {
    let mut graphs = Graphs::running();
    let stops = says(ABORT, 2);
    let waits = refused(Action::Command, Reason::LineIsFull);
    assert_eq!(graphs.flow.changed(MAIL, stops).map(|_| ()), waits);
    assert_eq!(graphs.flow.stop_may_return(MAIL), Ok(false));
    // The flow has followed the state, and needs only the answer.
    assert_eq!(graphs.flow.behind().count(), 0);
    assert_eq!(graphs.flow.changed(MAIL, stops).map(|_| ()), waits);
    graphs.stores();
    assert_eq!(graphs.flow.stop_may_return(MAIL), Ok(true));
    assert_eq!(graphs.flow.changed(MAIL, stops), Ok(Due::StopMayReturn));
}

/// Also what changes nothing in the flow is an action of the model with the states.
#[test]
fn lg1_at_zero_no_state_and_no_command_is_followed_in_the_middle_of_an_action() {
    let mut graphs = Graphs::running();
    let stopped = graphs.hears(ORDERS, says(ABORT, 1));
    assert_eq!(stopped, Due::StopMayReturn);
    // The start of `orders` changes the flow, and the store has not answered.
    assert_eq!(
        graphs.hears(ORDERS, says(Lifecycle::AtRest, 1)),
        Due::Nothing
    );
    let started = graphs.flow.changed(ORDERS, says(Lifecycle::Running, 1));
    assert_eq!(started, Ok(Due::Nothing));
    assert!(graphs.flow.flow().is_in_an_action());
    let waits = refused(Action::Command, Reason::LineIsFull);
    assert_eq!(graphs.flow.command(ORDERS, Command::Stop), waits);
    assert_eq!(
        graphs.flow.accept(ORDERS),
        refused(Action::Accept, Reason::LineIsFull)
    );
    // The same report again asks for nothing.
    let again = graphs.flow.changed(MAIL, says(Lifecycle::Running, 2));
    assert_eq!(again, Ok(Due::Nothing));
    let rests = says(ABORT, 2);
    assert_eq!(graphs.flow.changed(MAIL, rests).map(|_| ()), waits);
    // LG1: the flow has heard of a state that it has not followed, so no data goes on.
    assert_eq!(graphs.flow.behind().collect::<Vec<_>>(), [MAIL]);
    graphs.stores();
    let push = graphs.flow.create(ORDERS, 1, Vec::new());
    assert_eq!(push, Err(FlowError::NotFollowed(MAIL)));
    assert_eq!(graphs.hears(MAIL, rests), Due::StopMayReturn);
}

#[test]
fn lg3_l4_a_removal_at_zero_that_a_crash_cut_is_carried_out_after_it() {
    let mut graphs = Graphs::running();
    assert_eq!(graphs.hears(MAIL, says(ABORT, 2)), Due::StopMayReturn);
    let gone = |lifecycle| Report {
        lifecycle,
        object: None,
    };
    assert_eq!(graphs.hears(MAIL, gone(Lifecycle::AtRest)), Due::Nothing);
    let gone = gone(Lifecycle::NotInGraph);
    let (answer, left) = graphs
        .flow
        .with_part("erased", |flow| flow.changed(MAIL, gone));
    assert_eq!((answer, left), (Ok(Due::Nothing), None));
    let place = |graphs: &Graphs| graphs.flow.flow().world().readings[0].place;
    assert_eq!(place(&graphs), Place::None);
    let write = graphs.flow.next_write().expect("the removal");
    assert_eq!(write.part.as_ref().map(|part| part.component), Some(MAIL));
    let in_graph = BTreeSet::from([ORDERS]);
    let crash = graphs.flow.crash(&in_graph, graphs.store.stored());
    crash.expect("a crash");
    graphs.stores();
    assert_eq!(place(&graphs), Place::Placed);
    assert!(graphs.flow.behind().any(|c| c == MAIL));
    assert_eq!(graphs.hears(MAIL, gone), Due::Nothing);
    assert_eq!(place(&graphs), Place::None);
    let stored = &graphs.store.stored().readings[&from(ORDERS, MAIL)];
    assert_eq!(stored.place, Place::None);
}
