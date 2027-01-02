// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A store in memory, and the two flows with it. They have the names and the
//! methods of the flows of the crate, and answer for the store: where a step is
//! one with its write (the store may be no step behind, the graph begins or
//! comes back from a crash), the write is taken and answered in the same call,
//! as the models do it. So a test that is not about the write itself never sees
//! the middle of an action. Every other write is taken as soon as there is one,
//! and answered only when the test stores it: so the runs, the random scripts
//! and the properties go through the states with writes that are out. The tests
//! in `writes.rs` use the crate itself.

use std::collections::{BTreeSet, VecDeque};
use std::num::NonZeroUsize;
use std::ops::Deref;
use std::sync::Arc;

use drasi_graph_flow as core;
use drasi_graph_flow::{
    Change, Command, ComponentDefinition, ComponentId, Connection, Due, FlowError, Followed, Graph,
    GraphError, Log, Logged, LoggedGraphError, Logging, Memory, Output, PortId, Report, Stored,
    Ticket, Write,
};

/// A store in memory. It can fail at a chosen write, which is how a test ends
/// the process there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryStore<P, T = ()> {
    stored: Stored<P, T>,
    writes: u64,
    fails_at: Option<u64>,
    /// The writes that it was given and has not answered.
    held: VecDeque<Arc<Write<P, T>>>,
}

impl<P, T> Default for MemoryStore<P, T> {
    fn default() -> Self {
        Self {
            stored: Stored::default(),
            writes: 0,
            fails_at: None,
            held: VecDeque::new(),
        }
    }
}

impl<P, T> MemoryStore<P, T> {
    /// A store that fails once, at the write with this number, and does not
    /// have that write. The first write has the number 1: it is the graph at first.
    pub(crate) fn that_fails_at(write: u64) -> Self {
        Self {
            fails_at: Some(write),
            ..Self::default()
        }
    }

    /// What it has.
    pub(crate) fn stored(&self) -> &Stored<P, T> {
        &self.stored
    }

    /// A store that has this already.
    pub(crate) fn with(stored: Stored<P, T>) -> Self {
        Self {
            stored,
            ..Self::default()
        }
    }

    /// The next write fails, once.
    pub(crate) fn fails_next(&mut self) {
        self.fails_at = Some(self.writes + 1);
    }

    pub(crate) fn is_to_fail(&self) -> bool {
        self.fails_at.is_some()
    }

    /// How many writes it has.
    pub(crate) fn writes(&self) -> u64 {
        self.writes
    }
}

impl<P: Clone, T: Clone> MemoryStore<P, T> {
    /// Takes the next step. False: it has failed, and has not that step.
    pub(crate) fn write(&mut self, write: &Write<P, T>) -> bool {
        let number = self.writes + 1;
        if self.fails_at == Some(number) {
            self.fails_at = None;
            return false;
        }
        self.stored.apply(write);
        self.writes = number;
        true
    }
}

/// The part of the two flows of the crate that a store needs.
pub(crate) trait Line<P, T> {
    fn takes(&mut self) -> Option<Arc<Write<P, T>>>;
    fn has(&mut self, number: u64) -> Result<(), FlowError>;
    fn failed(&mut self, number: u64) -> Result<(), FlowError>;
}

macro_rules! line {
    ($flow:ident) => {
        impl<P: Clone, T> Line<P, T> for core::$flow<P, Logged<P, T>> {
            fn takes(&mut self) -> Option<Arc<Write<P, T>>> {
                self.next_write()
            }
            fn has(&mut self, number: u64) -> Result<(), FlowError> {
                self.store(number)
            }
            fn failed(&mut self, number: u64) -> Result<(), FlowError> {
                self.store_failed(number)
            }
        }
    };
}
line!(Flow);
line!(GraphFlow);

/// The store takes the next write, and answers at once.
pub(crate) fn store_next<P: Clone, T: Clone>(
    line: &mut impl Line<P, T>,
    store: &mut MemoryStore<P, T>,
) -> Result<(), FlowError> {
    let Some(write) = store.held.pop_front().or_else(|| line.takes()) else {
        // No write has this number, so the flow says why there is none.
        return line.has(0);
    };
    if store.write(&write) {
        return line.has(write.number);
    }
    // It takes none of those that come after this one.
    store.held.clear();
    line.failed(write.number)?;
    Err(FlowError::StoreFailed)
}

/// The store answers for the action that a flow is in the middle of. Else it
/// takes all that is on the line, and does not answer.
fn goes_on<P: Clone, T: Clone>(
    line: &mut impl Line<P, T>,
    store: &mut MemoryStore<P, T>,
    in_an_action: bool,
) -> Result<(), FlowError> {
    if in_an_action {
        return store_next(line, store);
    }
    store.held.extend(std::iter::from_fn(|| line.takes()));
    Ok(())
}

/// After a crash an answer for a write from before it is refused.
fn comes_too_late<P, T>(line: &mut impl Line<P, T>, store: &mut MemoryStore<P, T>) {
    for write in std::mem::take(&mut store.held) {
        let answer = line.has(write.number);
        assert!(answer.is_err(), "write {} is of before", write.number);
    }
}

/// What a flow logs, and what its store does after each action.
pub(crate) trait Kept<P>: Log<P> + Clone {
    fn ends(_: &mut core::Flow<P, Self>, _: &mut MemoryStore<P>) -> Result<(), FlowError> {
        Ok(())
    }

    fn ends_joined(
        _: &mut core::GraphFlow<P, Self>,
        _: &mut MemoryStore<P>,
    ) -> Result<(), FlowError> {
        Ok(())
    }
}

impl<P> Kept<P> for Memory {}

impl<P: Clone> Kept<P> for Logged<P> {
    fn ends(flow: &mut core::Flow<P, Self>, store: &mut MemoryStore<P>) -> Result<(), FlowError> {
        let in_an_action = flow.is_in_an_action();
        goes_on(flow, store, in_an_action)
    }

    fn ends_joined(
        flow: &mut core::GraphFlow<P, Self>,
        store: &mut MemoryStore<P>,
    ) -> Result<(), FlowError> {
        let in_an_action = flow.flow().is_in_an_action();
        goes_on(flow, store, in_an_action)
    }
}

/// What a flow logs, and what the store has of it.
#[derive(Debug)]
pub(crate) struct KeptLog<'a, P, L> {
    pub(crate) log: &'a L,
    pub(crate) store: &'a MemoryStore<P>,
}

impl<P, L> Clone for KeptLog<'_, P, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P, L> Copy for KeptLog<'_, P, L> {}

impl<'a, P, L> KeptLog<'a, P, L> {
    pub(crate) fn store(&self) -> &'a MemoryStore<P> {
        self.store
    }
}

impl<P, L> Deref for KeptLog<'_, P, L> {
    type Target = L;

    fn deref(&self) -> &L {
        self.log
    }
}

/// [`core::Flow`] with its store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Flow<P, L = Memory> {
    flow: core::Flow<P, L>,
    store: MemoryStore<P>,
}

/// The questions.
impl<P, L> Deref for Flow<P, L> {
    type Target = core::Flow<P, L>;

    fn deref(&self) -> &core::Flow<P, L> {
        &self.flow
    }
}

impl<P> Flow<P> {
    pub(crate) fn new(graph: Graph) -> Self {
        Self {
            flow: core::Flow::new(graph),
            store: MemoryStore::default(),
        }
    }

    pub(crate) fn restart_process(&mut self) -> Result<(), FlowError> {
        self.flow.restart_process()
    }
}

impl<P: Clone> Flow<P, Logged<P>> {
    pub(crate) fn logged(
        graph: Graph,
        logging: Logging,
        store: MemoryStore<P>,
    ) -> Result<Self, FlowError> {
        Self::of_a_new_process(graph, logging, store, 0)
    }

    /// The process that wrote the store has ended, and another one starts.
    pub(crate) fn of_a_new_process(
        graph: Graph,
        logging: Logging,
        mut store: MemoryStore<P>,
        graph_time: u64,
    ) -> Result<Self, FlowError> {
        // What the last process was told and did not write is gone with it.
        store.held.clear();
        let mut flow = core::Flow::logged(graph, logging, store.stored(), graph_time)?;
        Logged::ends(&mut flow, &mut store)?;
        Ok(Self { flow, store })
    }

    pub(crate) fn store(&mut self) -> Result<(), FlowError> {
        store_next(&mut self.flow, &mut self.store)?;
        Logged::ends(&mut self.flow, &mut self.store)
    }

    pub(crate) fn crash(&mut self) -> Result<(), FlowError> {
        self.flow.crash(self.store.stored())?;
        comes_too_late(&mut self.flow, &mut self.store);
        Logged::ends(&mut self.flow, &mut self.store)
    }

    pub(crate) fn accept(&mut self, source: ComponentId) -> Result<(), FlowError> {
        self.flow.accept(source)
    }
}

/// The actions: each with the answer of the store where the two are one.
macro_rules! actions {
    ($($name:ident($($arg:ident: $type:ty),*) -> $answer:ty;)*) => {
        $(pub(crate) fn $name(&mut self, $($arg: $type),*) -> Result<$answer, FlowError> {
            self.does(|flow| flow.$name($($arg),*))
        })*
    };
}

impl<P: Clone, L: Kept<P>> Flow<P, L> {
    pub(crate) fn log(&self) -> KeptLog<'_, P, L> {
        KeptLog {
            log: self.flow.log(),
            store: &self.store,
        }
    }

    fn does<R>(
        &mut self,
        action: impl FnOnce(&mut core::Flow<P, L>) -> Result<R, FlowError>,
    ) -> Result<R, FlowError> {
        let answer = action(&mut self.flow)?;
        L::ends(&mut self.flow, &mut self.store)?;
        Ok(answer)
    }

    actions! {
        create(source: ComponentId, source_time: u64, outputs: Vec<Output<P>>) -> ();
        take(connection: Connection) -> Ticket;
        process(ticket: Ticket, outputs: Vec<Output<P>>) -> ();
        hold(component: ComponentId) -> ();
        begin(component: ComponentId) -> ();
        open_streams(component: ComponentId) -> ();
        finish_load(component: ComponentId) -> ();
        restart(component: ComponentId) -> ();
        finish_drain(component: ComponentId) -> ();
        recover(component: ComponentId) -> ();
        tick() -> ();
        tick_by(n: u64) -> u64;
        command(component: ComponentId, command: Command) -> ();
        failure(component: ComponentId) -> ();
        start_again(component: ComponentId) -> ();
        resize(port: PortId, size: NonZeroUsize) -> ();
    }
}

/// [`core::GraphFlow`] with its store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GraphFlow<P, L = Memory> {
    joined: core::GraphFlow<P, L>,
    /// The flow in it, with the store.
    flow: Flow<P, L>,
}

/// The questions.
impl<P, L> Deref for GraphFlow<P, L> {
    type Target = core::GraphFlow<P, L>;

    fn deref(&self) -> &core::GraphFlow<P, L> {
        &self.joined
    }
}

impl<P: Clone> GraphFlow<P> {
    pub(crate) fn new(graph: Graph) -> Result<Self, GraphError> {
        Ok(Self::with(
            core::GraphFlow::new(graph)?,
            MemoryStore::default(),
        ))
    }
}

impl<P: Clone> GraphFlow<P, Logged<P>> {
    pub(crate) fn logged(
        graph: Graph,
        logging: Logging,
        store: MemoryStore<P>,
    ) -> Result<Self, LoggedGraphError> {
        Self::of_a_new_process(graph, logging, store, 0, &BTreeSet::new())
    }

    /// The process that wrote the store has ended, and another one starts.
    pub(crate) fn of_a_new_process(
        graph: Graph,
        logging: Logging,
        mut store: MemoryStore<P>,
        graph_time: u64,
        in_graph: &BTreeSet<ComponentId>,
    ) -> Result<Self, LoggedGraphError> {
        store.held.clear();
        let stored = store.stored();
        let mut joined = core::GraphFlow::logged(graph, logging, stored, graph_time, in_graph)?;
        Logged::ends_joined(&mut joined, &mut store)?;
        Ok(Self::with(joined, store))
    }

    pub(crate) fn store(&mut self) -> Result<(), FlowError> {
        self.seen(|flow, store| {
            store_next(flow, store)?;
            Logged::ends_joined(flow, store)
        })
    }

    /// Another store in the place of its own, for a process that begins after this one.
    pub(crate) fn has_the_store(&mut self, other: MemoryStore<P>) {
        self.seen(|_, store| *store = other);
    }

    /// The store fails at the next write, so the process ends in the middle of an action.
    pub(crate) fn fails_next(&mut self) {
        self.seen(|_, store| store.fails_next());
    }

    /// The store has the next write, and its answer does not come. Only a crash goes on.
    pub(crate) fn store_without_an_answer(&mut self) {
        self.seen(|flow, store| {
            let write = store.held.pop_front().or_else(|| flow.next_write());
            assert!(write.is_some_and(|write| store.write(&write)), "a write");
        });
    }

    pub(crate) fn crash(&mut self, in_graph: &BTreeSet<ComponentId>) -> Result<(), FlowError> {
        self.seen(|flow, store| {
            flow.crash(in_graph, store.stored())?;
            comes_too_late(flow, store);
            Logged::ends_joined(flow, store)
        })
    }

    pub(crate) fn accept(&mut self, source: ComponentId) -> Result<(), FlowError> {
        self.seen(|flow, _| flow.accept(source))
    }

    pub(crate) fn add_component(
        &mut self,
        definition: ComponentDefinition,
        is_reaction: bool,
    ) -> Result<ComponentId, GraphError> {
        self.seen(|flow, _| flow.add_component(definition, is_reaction))
    }

    pub(crate) fn remove_component(&mut self, component: ComponentId) -> Result<(), GraphError> {
        self.seen(|flow, _| flow.remove_component(component))
    }

    pub(crate) fn add_connection(&mut self, connection: Connection) -> Result<(), GraphError> {
        self.seen(|flow, _| flow.add_connection(connection))
    }

    pub(crate) fn remove_connection(&mut self, connection: Connection) -> Result<(), GraphError> {
        self.seen(|flow, _| flow.remove_connection(connection))
    }
}

impl<P: Clone, L: Kept<P>> GraphFlow<P, L> {
    fn with(joined: core::GraphFlow<P, L>, store: MemoryStore<P>) -> Self {
        Self {
            flow: Flow {
                flow: joined.flow().clone(),
                store,
            },
            joined,
        }
    }

    pub(crate) fn flow(&self) -> &Flow<P, L> {
        &self.flow
    }

    fn seen<R>(
        &mut self,
        call: impl FnOnce(&mut core::GraphFlow<P, L>, &mut MemoryStore<P>) -> R,
    ) -> R {
        let answer = call(&mut self.joined, &mut self.flow.store);
        self.flow.flow = self.joined.flow().clone();
        answer
    }

    fn does<R>(
        &mut self,
        action: impl FnOnce(&mut core::GraphFlow<P, L>) -> Result<R, FlowError>,
    ) -> Result<R, FlowError> {
        self.seen(|flow, store| {
            let answer = action(flow)?;
            L::ends_joined(flow, store)?;
            Ok(answer)
        })
    }

    pub(crate) fn change_component(
        &mut self,
        component: ComponentId,
        change: Change,
    ) -> Result<(), GraphError> {
        self.seen(|flow, _| flow.change_component(component, change))
    }

    /// Its steps are more than one action, so it can wait in the middle of one of them.
    pub(crate) fn changed(
        &mut self,
        component: ComponentId,
        report: Report,
    ) -> Result<Due, FlowError> {
        self.seen(|flow, store| loop {
            let answer = flow.changed(component, report);
            let again = answer.is_err_and(|error| error.waits_for_the_store())
                && flow.flow().is_in_an_action();
            L::ends_joined(flow, store)?;
            if !again {
                return answer;
            }
        })
    }

    actions! {
        leaves(component: ComponentId) -> ();
        stays(component: ComponentId) -> ();
        follow(component: ComponentId, report: Report) -> Followed;
        command(component: ComponentId, command: Command) -> ();
        create(source: ComponentId, source_time: u64, outputs: Vec<Output<P>>) -> ();
        take(connection: Connection) -> Ticket;
        process(ticket: Ticket, outputs: Vec<Output<P>>) -> ();
        hold(component: ComponentId) -> ();
        begin(component: ComponentId) -> ();
        open_streams(component: ComponentId) -> ();
        finish_load(component: ComponentId) -> ();
        restart(component: ComponentId) -> ();
        finish_drain(component: ComponentId) -> ();
        resize(port: PortId, size: NonZeroUsize) -> ();
        tick() -> ();
    }
}
