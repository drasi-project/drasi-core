// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_contracts::contract::{
    graph_side::{GraphSide, ReadOutPort, ReadPorts, StepWrites},
    Changes, Error, GraphTime, IndexHandle, OutPortSpec, Ports, PushError, Reader, Result,
};
use drasi_graph_flow::ComponentId as Place;
use futures_util::{
    future::BoxFuture,
    stream::{BoxStream, StreamExt},
};
use tokio::task::{coop::consume_budget, yield_now};

use crate::{
    shared::Shared,
    transforms::{is_of_the_graph, Form, NOT_FOR_A_COMPONENT},
    watch::{Followed, Hears, Refusal, Refused},
    world::{Answer, Origin, Owner, Staged, World},
    RunnerError, StateRead,
};

/// The graph's side of the contract for one component.
///
/// Each side is for one piece of work, or for the building of an object. When the
/// work has ended, every call of it is refused, whoever kept it: also when the
/// component runs again, and when another component has its place (C7, G5).
///
/// A question about a port, by a side whose work has ended, gets the answer of a port
/// that nothing reads: the contract has no error for it.
#[derive(Clone)]
pub(crate) struct Side {
    shared: Arc<Shared>,
    at: Place,
    owner: Owner,
    /// The `run` of the source that this side was made for. No other side can
    /// push.
    run: Option<u64>,
    /// The ports, for the side of a step: a step ends with its work, so nobody keeps it.
    ports: Option<Arc<Form>>,
    /// The state at an earlier moment, for a reader that starts (B2). Without
    /// it, the state as it is.
    state: Option<Arc<dyn StateRead>>,
    /// It reads what the graph has in the state for itself, which no component sees.
    for_the_graph: bool,
    /// The plan that it was made for, when the component had another one then (UF1). It is
    /// good from the exchange on.
    staged: Option<Arc<Staged>>,
    /// Who hears of its refused pushes. An object is built with a side that no push of the
    /// component comes through, and it has none.
    hears: Option<Arc<Hears>>,
}

impl Side {
    pub(crate) fn new(shared: Arc<Shared>, (at, owner): (Place, Owner)) -> Self {
        Self {
            hears: None,
            shared,
            at,
            owner,
            run: None,
            ports: None,
            state: None,
            for_the_graph: false,
            staged: None,
        }
    }

    /// The side for a work of which this one hears.
    pub(crate) fn heard_by(self, hears: Option<Arc<Hears>>) -> Self {
        Self { hears, ..self }
    }

    /// The side for an object of a plan that the component does not have yet.
    pub(crate) fn of_a_plan(self, staged: Arc<Staged>) -> Self {
        Self {
            staged: Some(staged),
            ..self
        }
    }

    /// The side that can push, as long as this `run` goes on.
    pub(crate) fn with_run(self, run: u64) -> Self {
        Self {
            run: Some(run),
            ..self
        }
    }

    /// The side for the steps of this work, which looks up its ports only here.
    pub(crate) fn for_steps(self) -> Self {
        Self {
            ports: self.ports().ok(),
            ..self
        }
    }

    /// The side that reads this state.
    pub(crate) fn with_state(self, state: Arc<dyn StateRead>) -> Self {
        Self {
            state: Some(state),
            ..self
        }
    }

    /// The side for what the graph remembers in the state of the component.
    pub(crate) fn for_the_graph(self) -> Self {
        Self {
            for_the_graph: true,
            ..self
        }
    }

    fn ask<T>(&self, question: impl FnOnce(&World) -> Option<T>) -> Option<T> {
        let world = self.shared.world().ok()?;
        self.is_good(&world).then(|| question(&world))?
    }

    fn is_good(&self, world: &World) -> bool {
        let staged = self.staged.as_ref();
        world.is_there(self.at, self.owner) && staged.is_none_or(|staged| staged.was_taken())
    }

    fn ports(&self) -> Result<Arc<Form>, PushError> {
        if let Some(ports) = &self.ports {
            return Ok(ports.clone());
        }
        let ports = self.ask(|world| world.ports(self.at));
        ports.ok_or(PushError::NotRunning)
    }

    /// The state, to read this map of it.
    fn state(&self, map: &str) -> Result<Arc<dyn StateRead>> {
        if is_of_the_graph(map) && !self.for_the_graph {
            return Err(Error::permanent(NOT_FOR_A_COMPONENT));
        }
        let state = self.ask(|world| self.state.clone().or_else(|| world.state(self.at)));
        state.ok_or_else(has_ended)
    }

    /// The one place that knows of each refusal of a push, wherever it was found. The lock is
    /// open here.
    #[cold]
    fn refused(&self, refused: Refused) -> PushError {
        if let Some(hears) = &self.hears {
            hears.tell(refused.told());
        }
        refused.error
    }

    /// The same for a push of a source, whose end its follower hears after that.
    #[cold]
    fn push_is_refused(&self, refused: Refused, followed: Option<Followed>) -> PushError {
        let reason = refused.reason;
        let error = self.refused(refused);
        Followed::push_ends(followed, Some(reason));
        error
    }

    /// The refusal of a push, when the graph was not asked for its ports.
    #[cold]
    fn refused_at_once(&self, error: PushError, writes: &StepWrites) -> Refused {
        let only = match (&writes.records[..], &self.hears) {
            ([(port, _)], Some(hears)) => hears.out_port(port),
            _ => None,
        };
        Refused::of_a_push(error, only)
    }

    /// The same for one that the store of the graph is the cause of.
    #[cold]
    fn refused_by_the_store(&self, error: RunnerError, writes: &StepWrites) -> Refused {
        self.refused_at_once(PushError::Store(Error::permanent(error)), writes)
    }

    /// The first half of a push of a source. Nobody has looked at it yet: a step checks each
    /// of its own. One look gives the ports and says if the source gives up its turn.
    #[inline]
    fn checks(&self, writes: &mut StepWrites) -> Result<bool, Refused> {
        refuse_maps_of_the_graph(writes)?;
        let look = |world: &World| {
            let gives = world.gives_a_turn(self.at, writes);
            Some((world.ports(self.at)?, gives))
        };
        match self.ask(look) {
            Some((ports, gives)) => {
                let records = std::mem::take(&mut writes.records).into_iter();
                let checked = records.map(|(port, changes)| {
                    let changes = checked(&ports, &port, changes)?;
                    Ok((port, changes))
                });
                writes.records = checked.collect::<Result<_, Refused>>()?;
                Ok(gives)
            }
            None if writes.records.is_empty() => Ok(false),
            None => Err(self.refused_at_once(PushError::NotRunning, writes)),
        }
    }

    /// The second half: the graph takes it. The error is what has to wait until the store of a
    /// logged graph is near enough (L2). What the graph has taken there gets its answer from the
    /// store.
    #[inline]
    fn gives(
        &self,
        writes: StepWrites,
        origin: &Origin,
    ) -> Result<Result<Option<Answer>, Refused>, StepWrites> {
        let (at, owner, run) = (self.at, self.owner, self.run);
        let can = |world: &World| world.can_push(at, owner, run, &writes, None);
        match self.shared.world_if(can) {
            Ok(Some(mut world)) => Ok(world.push(at, owner, run, writes, origin)),
            Ok(None) => Err(writes),
            Err(error) => Ok(Err(self.refused_by_the_store(error, &writes))),
        }
    }

    /// The same after the wait. Nothing of the push has happened before it.
    async fn gives_later(
        self,
        writes: StepWrites,
        origin: Origin,
    ) -> Result<Option<Answer>, Refused> {
        let _goes_on = self.shared.push_goes_on();
        let (at, owner, run) = (self.at, self.owner, self.run);
        let place = self.shared.queues(at, owner).await;
        let mut gave_a_turn = false;
        loop {
            let answer = {
                let refused = |error| self.refused_by_the_store(error, &writes);
                let mut world = self.shared.world().map_err(|error| refused(error.into()))?;
                let can = world.can_push(at, owner, run, &writes, place.as_ref());
                match (can.map_err(refused)?, &place) {
                    (false, Some(place)) => {
                        world.push_waits(at, &writes, place).map_err(refused)?;
                        Some((self.shared.next_answer(), &place.turn))
                    }
                    (true, Some(place))
                        if !gave_a_turn && world.gives_up_its_place(at, &writes, place) =>
                    {
                        gave_a_turn = true;
                        None
                    }
                    _ => return world.push(at, owner, run, writes, &origin),
                }
            };
            match answer {
                Some((answer, turn)) => self.shared.is_told(turn, answer).await,
                None => yield_now().await,
            }
        }
    }

    /// L3: the graph has the push, and only the store says how it ends: also when the component
    /// has stopped or left since.
    async fn waits_for(self, answer: Answer) -> Result<(), PushError> {
        let stored = tokio::select! {
            biased;
            answer = answer => answer.unwrap_or(Err(RunnerError::Closed)),
            () = self.shared.is_broken() => {
                Err(self.shared.world().err().map_or(RunnerError::Closed, Into::into))
            }
        };
        stored.map_err(|error| PushError::Store(Error::permanent(error)))
    }
}

fn out_port<'a>(ports: &'a Ports, port: &str) -> Result<&'a OutPortSpec, PushError> {
    let mut declared = ports.out_ports().iter();
    let declared = declared.find(|declared| declared.name() == port);
    declared.ok_or_else(|| PushError::NoSuchPort {
        port: port.to_owned(),
    })
}

/// C3: the changes, in the form in which they go through the OUT port: after its
/// transforms, and checked.
pub(crate) fn checked(ports: &Form, port: &str, changes: Changes) -> Result<Changes, Refused> {
    let declared = out_port(ports, port)?;
    let changes = ports.sent(port, changes);
    let refused = |reason, error| {
        let mut declared = ports.out_ports().iter();
        let number = declared.position(|declared| declared.name() == port);
        Refused::at(number.map(|number| ports.out_name(number)), reason, error)
    };
    let changes = changes.map_err(|error| refused(Refusal::Transform, error))?;
    let fits = declared.check(&changes);
    fits.map_err(|error| refused(Refusal::Schema, error))?;
    Ok(changes)
}

/// What a component writes must not be in a map of the graph.
pub(crate) fn refuse_maps_of_the_graph(writes: &StepWrites) -> Result<(), PushError> {
    let mut written = writes.state.keys();
    match written.find(|(map, _)| is_of_the_graph(map)) {
        Some((map, _)) => Err(PushError::NotStorable {
            key: map.escape_default().to_string(),
            reason: NOT_FOR_A_COMPONENT.to_owned(),
        }),
        None => Ok(()),
    }
}

fn has_ended() -> Error {
    Error::permanent("the work that this was made for has ended")
}

impl GraphSide for Side {
    /// It happens when the future is polled. A source that pushes in a tight
    /// loop takes its turn with the other tasks of the runtime, and never waits
    /// for a reader (S3): see [`World::gives_a_turn`].
    ///
    /// L3: in a logged graph it returns when the store has the push. A push that is dropped
    /// before that can be in the graph.
    ///
    /// Who follows the push is asked here, on the task of the author, and hears its end with the
    /// answer.
    fn push(&self, mut writes: StepWrites) -> BoxFuture<'static, Result<(), PushError>> {
        let side = self.clone();
        Box::pin(async move {
            let hears = side.hears.as_ref();
            let mut followed = hears.and_then(|hears| hears.follows_a_push(&writes));
            consume_budget().await;
            let gives = match side.checks(&mut writes) {
                Ok(gives) => gives,
                Err(refused) => return Err(side.push_is_refused(refused, followed)),
            };
            let goes_on = if gives {
                let goes_on = side.shared.push_goes_on();
                yield_now().await;
                Some(goes_on)
            } else {
                None
            };
            let origin = Followed::pushes(&mut followed, &writes);
            let given = match side.gives(writes, &origin) {
                Ok(given) => given,
                // In a box, so that a push that does not wait is not larger for it.
                Err(writes) => Box::pin(side.clone().gives_later(writes, origin)).await,
            };
            drop(goes_on);
            let answer = match given {
                Ok(None) => Ok(()),
                Ok(Some(answer)) => Box::pin(side.waits_for(answer)).await,
                Err(refused) => return Err(side.push_is_refused(refused, followed)),
            };
            let refused = answer.is_err().then_some(Refusal::Store);
            Followed::push_ends(followed, refused);
            answer
        })
    }

    fn check(&self, port: &str, changes: Changes) -> Result<Changes, PushError> {
        let ports = self.ports().map_err(|error| {
            let port = self.hears.as_ref().and_then(|hears| hears.out_port(port));
            Refused::of_a_push(error, port)
        });
        let checked = ports.and_then(|ports| checked(&ports, port, changes));
        checked.map_err(|refused| self.refused(refused))
    }

    fn has_notice_port(&self, port: &str) -> bool {
        let ports = self.ask(|world| world.ports(self.at));
        ports.is_some_and(|ports| ports.notice_ports().iter().any(|name| name == port))
    }

    fn check_port(&self, port: &str) -> Result<(), PushError> {
        let ports = self.ports()?;
        out_port(&ports, port).map(|_| ())
    }

    fn would_lose_a_reader(&self, port: &str) -> bool {
        self.ask(|world| world.would_lose_a_reader(self.at, port))
            .unwrap_or_default()
    }

    fn readers(&self, port: &str) -> Vec<Reader> {
        self.ask(|world| world.readers(self.at, port))
            .unwrap_or_default()
    }

    fn size(&self, port: &str) -> usize {
        self.ask(|world| world.size(self.at, port))
            .unwrap_or_default()
    }

    fn resize(&self, port: &str, records: usize) -> BoxFuture<'static, Result<()>> {
        let (side, port) = (self.clone(), port.to_owned());
        Box::pin(async move {
            loop {
                let answer = {
                    let mut world = side.shared.world()?;
                    if !side.is_good(&world) {
                        return Err(PushError::NotRunning.into());
                    }
                    if world.resize(side.at, &port, records)? {
                        return Ok(());
                    }
                    side.shared.next_answer()
                };
                side.shared.has_answered(answer).await;
            }
        })
    }

    fn graph_time(&self) -> GraphTime {
        self.shared.now()
    }

    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>> {
        match self.state(map) {
            Ok(state) => state.read(map, key),
            Err(error) => Box::pin(std::future::ready(Err(error))),
        }
    }

    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
        match self.state(map) {
            Ok(state) => state.entries(map),
            Err(error) => futures_util::stream::iter([Err(error)]).boxed(),
        }
    }

    fn index(&self) -> Result<IndexHandle> {
        let world = self.shared.world()?;
        if !world.is_there(self.at, self.owner) {
            return Err(has_ended());
        }
        match &self.staged {
            // The only thing that it answers before the exchange: the object is built with it.
            Some(staged) => staged.index(),
            None => world.index_of(self.at),
        }
    }
}
