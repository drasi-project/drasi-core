// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a graph logs of the data that flows: nothing, or all of it. The
//! actions of a component are the same functions in both graphs, and ask the
//! [`Log`] of their graph what the rules of the logged graph add.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::action::{Action, FlowError, Reason};
use crate::graph::{ComponentId, Connection, Graph, PortId};
use crate::stored::{
    BufferWrite, Part, Stored, StoredComponent, StoredInputs, StoredReading, Write,
};
use crate::world::{stands_for, Buffer, Reading, Switch, World};

/// Which of the two graphs a [`Flow`](crate::Flow) is: [`Memory`] or
/// [`Logged`]. It is not for others to implement.
///
/// What a method answers when it is not defined is what holds in the memory graph.
pub trait Log<P> {
    /// Whether the graph logs the data.
    const LOGGED: bool;

    /// L2: a step that goes onto the line of writes waits while the store is as
    /// far behind as it may be. Nothing happens after the store has failed.
    fn may_happen(&self, _action: Action) -> Result<(), FlowError> {
        Ok(())
    }

    /// L2: an action has changed the graph, and is over only when the store has its write.
    fn is_in_an_action(&self) -> bool {
        false
    }

    /// L1: a step of this component goes onto the line of writes, whole.
    fn logged(&mut self, _graph: &Graph, _world: &World<P>, _component: Option<ComponentId>) {}

    /// The definition has changed. LG5: that is no step on the line of writes.
    fn moved(&mut self, _old: &Graph, _new: &Graph, _world: &World<P>) {}

    /// The same when a component that holds nothing has another definition in its place. LG3: of
    /// what the store has of the component before, nothing is for this one.
    fn changed_in_place(
        &mut self,
        _old: &Graph,
        _new: &Graph,
        _world: &World<P>,
        _component: ComponentId,
    ) {
    }

    /// L3: the component is given only what the store has.
    fn is_reaction(&self, _component: usize) -> bool {
        false
    }

    /// L3: the store has the record with this number on the port, of the present epoch.
    fn has(&self, _graph: &Graph, _world: &World<P>, _port: usize, _number: u64) -> bool {
        true
    }

    /// A15: the store has every step of this sender.
    fn has_all_of(&self, _graph: &Graph, _world: &World<P>, _sender: usize) -> bool {
        true
    }
}

/// M1: the memory graph logs none of the data that flows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory;

impl<P> Log<P> for Memory {
    const LOGGED: bool = false;
}

/// How a graph logs its data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Logging {
    /// L2: how many steps the store may be behind the graph. At zero every
    /// step is stored as it happens: nothing else happens until the store has it.
    pub ahead: usize,
    /// L3: the components that are given a record only when the store has it.
    pub reactions: BTreeSet<ComponentId>,
}

/// The switch of a component that the store has nothing of, when the graph
/// comes back from the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switches {
    /// As its definition says.
    AsDefined,
    /// Off: the component does not run yet (LG1).
    Off,
}

/// L1: the logged graph: the one line of writes to its store. The store itself
/// is the caller's. `T` is the caller's part of a write ([`Part`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Logged<P, T = ()> {
    logging: Logging,
    /// The steps that the store does not have yet, the oldest first. Shared
    /// with the caller, who stores them in this order.
    line: VecDeque<Arc<Write<P, T>>>,
    /// The caller has taken so many writes at the front of the line, and has not answered.
    out: usize,
    /// The graph has changed by an action that is one with its write: the
    /// models store it in the same action. It is over when the store has it.
    in_an_action: bool,
    /// The number of the last write.
    number: u64,
    /// The caller's part of the action that is called now.
    part: Option<T>,
    /// The graph after the last step that went onto the line.
    last: Marks,
    /// The graph as the store has it.
    disk: Marks,
    /// What the definition does not have any more, and no write says yet.
    left: Left,
    /// The components that had a place before the one that has it now, or that had it last.
    former: BTreeMap<ComponentId, Former>,
    /// L3: how many changes of each source were answered "accepted".
    accepted: Vec<u64>,
    /// The store has failed. The process has to end, and to start again from what the store has.
    failed: bool,
}

/// What left the definition, for the next write.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Left {
    /// Each with its epoch.
    components: BTreeMap<ComponentId, u64>,
    readings: BTreeSet<Connection>,
}

/// A component that had a place and left the definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Former {
    /// C9: its last epoch. What the store has of an epoch up to this one is of
    /// it, because the component after it begins with a higher one.
    pub(crate) epoch: u64,
    /// The last write that can have something of it.
    write: u64,
}

/// How far a moment of the graph is, without its records: what the guards ask
/// about the store, and what the next write is compared with. The lists have
/// the order of those of the [`World`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Marks {
    components: Vec<StoredComponent>,
    buffers: Vec<BufferMark>,
    readings: Vec<StoredReading>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BufferMark {
    size: usize,
    base: u64,
    end: u64,
}

/// Puts the row at its place. Says whether it is another one than was there.
fn put<T: PartialEq>(rows: &mut Vec<T>, at: usize, row: T) -> bool {
    match rows.get_mut(at) {
        Some(old) if *old == row => return false,
        Some(old) => *old = row,
        None => rows.push(row),
    }
    true
}

impl Marks {
    /// The marks of a whole graph.
    fn of<P: Clone>(graph: &Graph, world: &World<P>) -> Self {
        let mut marks = Self::default();
        marks.advance::<P, ()>(graph, world, 0, None, Left::default());
        marks
    }

    /// Goes on to the graph as it is now. What it finds changed is the write.
    fn advance<P: Clone, T>(
        &mut self,
        graph: &Graph,
        world: &World<P>,
        number: u64,
        part: Option<Part<T>>,
        left: Left,
    ) -> Write<P, T> {
        let mut write = Write {
            number,
            part,
            removed_components: left.components.into_iter().collect(),
            removed_readings: left.readings.into_iter().collect(),
            graph_time: world.now,
            components: Vec::new(),
            buffers: Vec::new(),
            readings: Vec::new(),
        };
        // The buffers go first: they are compared with the epoch that the component had.
        for (at, (port, buffer)) in graph.ports().zip(&world.buffers).enumerate() {
            let epoch = |rows: &[StoredComponent]| rows.get(port.component.0).map(|row| row.epoch);
            let now = world.components.get(port.component.0).map(|c| c.epoch);
            let begins_again = epoch(&self.components) != now;
            let had = if begins_again {
                0
            } else {
                self.buffers.get(at).map_or(0, |mark| mark.end)
            };
            if put(&mut self.buffers, at, BufferMark::of(buffer)) || begins_again {
                write.buffers.push(BufferWrite {
                    port,
                    begins_again,
                    size: buffer.size,
                    base: buffer.base,
                    records: buffer.sent_after(had).cloned().collect(),
                });
            }
        }
        for (at, state) in world.components.iter().enumerate() {
            let row = StoredComponent::of(state);
            if put(&mut self.components, at, row) && graph.definition(at).is_some() {
                write.components.push((ComponentId(at), row));
            }
        }
        for (at, (connection, reading)) in graph.connections().zip(&world.readings).enumerate() {
            let row = StoredReading::of(reading);
            if put(&mut self.readings, at, row) {
                write.readings.push((connection, row));
            }
        }
        write
    }

    /// The definition has changed, and the lists get the order of the new
    /// graph. What is new there is as in the world, so no write says it: the
    /// store has nothing of it, and that means the same.
    fn moved<P>(&mut self, old: &Graph, new: &Graph, world: &World<P>) {
        for (at, state) in world.components.iter().enumerate() {
            let removed = old.definition(at).is_some() && new.definition(at).is_none();
            match self.components.get_mut(at) {
                None => self.components.push(StoredComponent::of(state)),
                Some(row) if removed => *row = StoredComponent::of(state),
                // This follows from the inputs, also after a crash (`World::from_stored`).
                Some(row) if old.is_source(at) != new.is_source(at) => row.phase = state.phase,
                Some(_) => {}
            }
        }
        let buffers: BTreeMap<PortId, BufferMark> =
            old.ports().zip(self.buffers.drain(..)).collect();
        let marks = new.ports().zip(&world.buffers);
        self.buffers = marks
            .map(|(id, now)| {
                let kept = buffers.get(&id).copied();
                kept.unwrap_or_else(|| BufferMark::of(now))
            })
            .collect();
        let readings: BTreeMap<Connection, StoredReading> =
            old.connections().zip(self.readings.drain(..)).collect();
        let marks = new.connections().zip(&world.readings);
        self.readings = marks
            .map(|(id, now)| {
                let kept = readings.get(&id).copied();
                kept.unwrap_or_else(|| StoredReading::of(now))
            })
            .collect();
    }

    /// The same for a component that has another definition in its place: also of its row, its
    /// buffers and its connections the store has nothing. So the next write says that a reader of
    /// it has lost its place.
    fn changed_in_place<P>(&mut self, old: &Graph, new: &Graph, world: &World<P>, c: usize) {
        self.moved(old, new, world);
        if let (Some(row), Some(state)) = (self.components.get_mut(c), world.components.get(c)) {
            *row = StoredComponent::of(state);
        }
        for p in new.outputs(c) {
            if let (Some(mark), Some(buffer)) = (self.buffers.get_mut(*p), world.buffers.get(*p)) {
                *mark = BufferMark::of(buffer);
            }
        }
        for (connection, row) in new.connections().zip(&mut self.readings) {
            if connection.is_of(ComponentId(c)) {
                *row = StoredReading::of(&Reading::FIRST);
            }
        }
    }

    /// Goes on by one write. What it has of a component that left its place since is not looked at.
    fn apply<P, T>(
        &mut self,
        graph: &Graph,
        former: &BTreeMap<ComponentId, Former>,
        write: &Write<P, T>,
    ) {
        let is_of_a_former = |c: &ComponentId| {
            let last = former.get(c).map(|former| former.write);
            last.is_some_and(|last| write.number <= last)
        };
        for (component, row) in &write.components {
            if !is_of_a_former(component) {
                put(&mut self.components, component.0, *row);
            }
        }
        for change in &write.buffers {
            if is_of_a_former(&change.port.component) {
                continue;
            }
            let Some(at) = graph.port(change.port) else {
                continue;
            };
            let had = self
                .buffers
                .get(at)
                .filter(|_| !change.begins_again)
                .map_or(0, |mark| mark.end);
            let last = change.records.last().map_or(0, |record| record.number);
            let mark = BufferMark {
                size: change.size,
                base: change.base,
                // Without a new record in the buffer, all that were sent since have left it too.
                end: had.max(last).max(change.base),
            };
            put(&mut self.buffers, at, mark);
        }
        for (connection, row) in &write.readings {
            if let Some(at) = graph.connection(*connection) {
                put(&mut self.readings, at, *row);
            }
        }
    }
}

impl BufferMark {
    fn of<P>(buffer: &Buffer<P>) -> Self {
        Self {
            size: buffer.size,
            base: buffer.base,
            end: buffer.end(),
        }
    }
}

impl<P: Clone, T> Logged<P, T> {
    /// The log of a new flow, and the world that it begins with: `first` when
    /// the store is empty, and else the graph as it comes back from the store.
    pub(crate) fn begin(
        graph: &Graph,
        first: World<P>,
        logging: Logging,
        graph_time: u64,
        stored: &Stored<P, T>,
        switches: Switches,
    ) -> Result<(Self, World<P>), FlowError> {
        let known = |id: &ComponentId| graph.definition(id.0).is_some();
        if let Some(unknown) = logging.reactions.iter().find(|id| !known(id)) {
            return Err(FlowError::UnknownComponent(*unknown));
        }
        let mut log = Self::nothing(logging);
        if stored.is_empty() {
            // The graph at first is the first write. The models' `init`, which is over when the store has it.
            let mut world = first;
            world.now = graph_time;
            log.accepted = vec![0; world.components.len()];
            log.put_on_the_line(graph, &world, None);
            return Ok((log, world));
        }
        let world = log.begin_again(graph, graph_time, stored, switches)?;
        // L3: nobody knows any more what a source was answered, and the store has these changes.
        log.accepted = world.components.iter().map(|state| state.made).collect();
        Ok((log, world))
    }

    fn nothing(logging: Logging) -> Self {
        Self {
            logging,
            line: VecDeque::new(),
            out: 0,
            in_an_action: true,
            number: 0,
            part: None,
            last: Marks::default(),
            disk: Marks::default(),
            left: Left::default(),
            former: BTreeMap::new(),
            accepted: Vec::new(),
            failed: false,
        }
    }

    fn put_on_the_line(&mut self, graph: &Graph, world: &World<P>, part: Option<Part<T>>) {
        self.number = self.number.saturating_add(1);
        let write = self.last.advance(
            graph,
            world,
            self.number,
            part,
            std::mem::take(&mut self.left),
        );
        self.line.push_back(Arc::new(write));
    }

    /// L3: the source answers "accepted" for its next change.
    pub(crate) fn accept_next(&mut self, source: usize) -> Result<(), FlowError> {
        self.may_happen(Action::Accept)?;
        let made = self.disk.components.get(source).map_or(0, |row| row.made);
        match self.accepted.get_mut(source) {
            Some(accepted) if *accepted < made => {
                *accepted = accepted.saturating_add(1);
                Ok(())
            }
            _ => Err(FlowError::Refused {
                action: Action::Accept,
                reason: Reason::NothingToAccept,
            }),
        }
    }

    /// L4: the graph as it comes back from the store after a crash. The line
    /// is gone, and with it a write that the caller had taken and not answered.
    /// The models' `crash` is over when the store has the graph as it wakes up.
    pub(crate) fn begin_again(
        &mut self,
        graph: &Graph,
        graph_time: u64,
        stored: &Stored<P, T>,
        switches: Switches,
    ) -> Result<World<P>, FlowError> {
        let Some(mut world) = World::from_stored(graph, stored, &self.former) else {
            // Nothing but another crash goes on.
            self.failed = true;
            return Err(FlowError::StoreFailed);
        };
        self.line.clear();
        self.out = 0;
        self.disk = Marks::of(graph, &world);
        self.last = self.disk.clone();
        self.left = self.left_in(graph, stored);
        if switches == Switches::AsDefined {
            // This comes after the marks, so the next write says it.
            for (c, definition) in graph.components() {
                let is_new = !stored.components.contains_key(&c);
                if let Some(state) = world.components.get_mut(c.0) {
                    if is_new && definition.switched_on {
                        state.switch = Switch::On;
                    }
                }
            }
        }
        for (c, former) in &mut self.former {
            let row = stored.components.get(c);
            if row.is_none_or(|row| row.epoch <= former.epoch) {
                // Its later epochs are gone with the line, and come again.
                former.epoch = world.components.get(c.0).map_or(0, |state| state.epoch);
            }
        }
        for c in self.left.components.keys() {
            // Another component has its place now, and can still have a reader of it.
            world.readers_lose_their_places(graph, c.0);
        }
        for (c, epoch) in with_other_ports(graph, stored, &self.former) {
            world.released(graph, c.0);
            world.begun_again(graph, c.0);
            // Its new state is in the same write. So no row of it is left, also none of a port that went.
            self.left.components.insert(c, epoch);
        }
        world.tidy(graph);
        // C8: Graph Time is never turned back.
        world.awake(graph, graph_time.max(stored.graph_time));
        self.put_on_the_line(graph, &world, None);
        self.in_an_action = true;
        self.failed = false;
        Ok(world)
    }

    /// LG3, LG5: what the store has and the definition has not.
    fn left_in(&self, graph: &Graph, stored: &Stored<P, T>) -> Left {
        let rows = stored.components.iter();
        let components: BTreeMap<ComponentId, u64> = rows
            .filter(|(c, row)| !stands_for(graph, &self.former, **c, row))
            .map(|(c, row)| (*c, row.epoch))
            .collect();
        let readings = stored.readings.keys().copied();
        let gone =
            |k: &Connection| graph.connection(*k).is_none() || components.contains_key(&k.reader);
        Left {
            readings: readings.filter(gone).collect(),
            components,
        }
    }
}

/// LG3, G6: the components of which the store has data that was made from other
/// inputs than the graph has for them now, or that sent it through other OUT
/// ports, each with its epoch there. They were erased before that changed, or
/// will never be, because it happened while no process was there.
fn with_other_ports<P, T>(
    graph: &Graph,
    stored: &Stored<P, T>,
    former: &BTreeMap<ComponentId, Former>,
) -> Vec<(ComponentId, u64)> {
    let inputs = stored.inputs();
    let none = StoredInputs::default();
    let rows = stored.components.iter();
    rows.filter(|(c, row)| {
        let of_the_store = inputs.get(c).unwrap_or(&none);
        let of_the_graph = graph.inputs(c.0).iter().filter_map(|k| graph.link(*k));
        let reads_others = || {
            !of_the_graph
                .map(|link| &link.id)
                .eq(&of_the_store.connections)
        };
        stands_for(graph, former, **c, row)
            && (stored.has_other_outputs(graph, **c)
                || (of_the_store.have_run(row) && reads_others()))
    })
    .map(|(c, row)| (*c, row.epoch))
    .collect()
}

impl<P, T> Logged<P, T> {
    /// L1: the oldest write of the line that is not out.
    pub(crate) fn next_write(&mut self) -> Option<Arc<Write<P, T>>> {
        if self.failed {
            return None;
        }
        let write = self.line.get(self.out)?;
        self.out += 1;
        Some(Arc::clone(write))
    }

    /// The answer is for a write that is out, and that is one of the first `of` of the line.
    fn require_out(&self, number: u64, of: usize) -> Result<(), FlowError> {
        self.require_working()?;
        let mut out = self.line.iter().take(self.out.min(of));
        if out.any(|write| write.number == number) {
            return Ok(());
        }
        let reason = match self.line.is_empty() {
            true => Reason::NothingToStore,
            false => Reason::NotTheWriteThatIsOut,
        };
        Err(FlowError::Refused {
            action: Action::Store,
            reason,
        })
    }

    /// L1: the oldest step on the line has reached the store. The model's `store`.
    pub(crate) fn stored(&mut self, graph: &Graph, number: u64) -> Result<(), FlowError> {
        self.require_out(number, 1)?;
        if let Some(write) = self.line.pop_front() {
            self.disk.apply(graph, &self.former, &write);
        }
        self.out -= 1;
        self.in_an_action = false;
        Ok(())
    }

    pub(crate) fn store_failed(&mut self, number: u64) -> Result<(), FlowError> {
        self.require_out(number, self.out)?;
        self.out = 0;
        self.failed = true;
        Ok(())
    }

    /// LG3, C9: what the store has of the component, up to this epoch, is of one that has the place
    /// no more. L3: the next one is told of its own changes only.
    fn has_left(&mut self, component: ComponentId, epoch: u64) {
        self.left.components.insert(component, epoch);
        let write = self.number;
        self.former.insert(component, Former { epoch, write });
        put(&mut self.accepted, component.0, 0);
    }

    /// L3: the component that was added now is a reaction.
    pub(crate) fn add_reaction(&mut self, component: ComponentId) {
        self.logging.reactions.insert(component);
    }

    /// Puts the caller's part in, or takes it out. Gives back what was there.
    pub(crate) fn exchange_part(&mut self, part: Option<T>) -> Option<T> {
        std::mem::replace(&mut self.part, part)
    }

    /// L1: the steps that the store does not have yet, the oldest first. The
    /// writes that are out are the first of them until they are answered.
    pub fn line(&self) -> impl ExactSizeIterator<Item = &Write<P, T>> {
        self.line.iter().map(|write| &**write)
    }

    /// The caller has taken a write and has not answered it yet.
    pub fn write_is_out(&self) -> bool {
        self.out > 0
    }

    /// [`Flow::next_write`](crate::Flow::next_write) has one to give.
    pub fn has_a_write_to_give(&self) -> bool {
        !self.failed && self.out < self.line.len()
    }

    /// L2, L3: how the graph logs its data.
    pub fn logging(&self) -> &Logging {
        &self.logging
    }

    /// L3: how many changes of a source were answered "accepted".
    pub fn accepted(&self, source: ComponentId) -> Option<u64> {
        self.accepted.get(source.0).copied()
    }

    /// The store has failed: only [`Flow::crash`](crate::Flow::crash) goes on.
    pub fn has_failed(&self) -> bool {
        self.failed
    }

    pub(crate) fn require_working(&self) -> Result<(), FlowError> {
        if self.failed {
            Err(FlowError::StoreFailed)
        } else {
            Ok(())
        }
    }
}

impl<P: Clone, T> Log<P> for Logged<P, T> {
    const LOGGED: bool = true;

    fn may_happen(&self, action: Action) -> Result<(), FlowError> {
        self.require_working()?;
        let full = action.is_logged() && self.line.len() >= self.logging.ahead.max(1);
        if self.in_an_action || full {
            return Err(FlowError::Refused {
                action,
                reason: Reason::LineIsFull,
            });
        }
        Ok(())
    }

    fn is_in_an_action(&self) -> bool {
        self.in_an_action
    }

    fn logged(&mut self, graph: &Graph, world: &World<P>, component: Option<ComponentId>) {
        let of = component.and_then(|c| Some((c, world.components.get(c.0)?)));
        let part = of.and_then(|(component, state)| {
            Some(Part {
                component,
                epoch: state.epoch,
                step: state.steps,
                value: self.part.take()?,
            })
        });
        self.put_on_the_line(graph, world, part);
        // The models have no line at zero: the step and its write are one action.
        self.in_an_action = self.logging.ahead == 0;
    }

    fn moved(&mut self, old: &Graph, new: &Graph, world: &World<P>) {
        for (at, state) in world.components.iter().enumerate() {
            let c = ComponentId(at);
            match (old.definition(at), new.definition(at)) {
                (Some(_), None) => {
                    self.has_left(c, state.epoch);
                    self.logging.reactions.remove(&c);
                }
                (None, _) if at >= self.accepted.len() => self.accepted.push(0),
                _ => {}
            }
        }
        let gone = old.connections().filter(|k| new.connection(*k).is_none());
        self.left.readings.extend(gone);
        self.last.moved(old, new, world);
        self.disk.moved(old, new, world);
    }

    fn changed_in_place(
        &mut self,
        old: &Graph,
        new: &Graph,
        world: &World<P>,
        component: ComponentId,
    ) {
        let c = component.0;
        let epoch = world.components.get(c).map_or(0, |state| state.epoch);
        self.has_left(component, epoch);
        let of_it = old.connections().filter(|k| k.is_of(component));
        self.left.readings.extend(of_it);
        self.last.changed_in_place(old, new, world, c);
        self.disk.changed_in_place(old, new, world, c);
    }

    fn is_reaction(&self, component: usize) -> bool {
        self.logging.reactions.contains(&ComponentId(component))
    }

    fn has(&self, graph: &Graph, world: &World<P>, port: usize, number: u64) -> bool {
        let Some(sender) = graph.all_ports().get(port).map(|p| p.id.component.0) else {
            return false;
        };
        let stored = self.disk.components.get(sender).map(|row| row.epoch);
        stored == world.components.get(sender).map(|state| state.epoch)
            && self
                .disk
                .buffers
                .get(port)
                .is_some_and(|mark| number <= mark.end)
    }

    fn has_all_of(&self, graph: &Graph, world: &World<P>, sender: usize) -> bool {
        let (Some(row), Some(state)) = (
            self.disk.components.get(sender),
            world.components.get(sender),
        ) else {
            return false;
        };
        row.epoch == state.epoch
            && row.steps == state.steps
            && row.phase == state.phase
            && graph.outputs(sender).iter().all(|p| {
                let end = self.disk.buffers.get(*p).map(|mark| mark.end);
                end == world.buffers.get(*p).map(Buffer::end)
            })
    }
}
