// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The work of one component: one task, which owns the object while the
//! component runs.

mod load;

use std::{
    future::{pending, poll_fn},
    panic::AssertUnwindSafe,
    pin::pin,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc,
    },
    task::Poll,
    time::Duration,
};

use drasi_contracts::contract::{
    graph_side::{self, GraphSide, MarkRecord, StepWrites},
    Changes, ComponentId, ComponentObject, Error, IndexHandle, PushError, Record, Result,
};
use drasi_core_types::interface::AccumulatorIndex;
use drasi_graph_flow::{ComponentId as Place, FlowError, Ticket};
use futures_util::{future::Either, Future, FutureExt};
use serde_json::Value;
use tokio::{
    sync::watch,
    task::{coop::consume_budget, yield_now},
    time::{sleep, Instant},
};

use crate::{
    session::{text, uncut, Session, Sessions, Tasks},
    shared::{Locked, Shared},
    side::{refuse_maps_of_the_graph, Side},
    transforms::Form,
    turns::AtTheLine,
    watch::{Hears, StepWatch},
    world::{Next, Origin, Owner, World},
    BuiltObject, Failure, RunEnd, RunnerError, SettingsAnswer,
};

/// Does the work of a component until it has ceased and its object can go back, and
/// gives it back. Every future of the work borrows the object here, so all of them are
/// gone before the object moves.
pub(crate) async fn work(
    shared: Arc<Shared>,
    (at, number): (Place, u64),
    BuiltObject {
        component,
        number: its_number,
        object,
    }: BuiltObject,
) {
    let (sessions, ports, hears) = match shared.world() {
        Ok(world) => (
            world.sessions_of(at).ok().flatten(),
            world.ports(at),
            world.who_hears(at),
        ),
        Err(_) => (None, None, None),
    };
    let work = Work {
        shared: &shared,
        at,
        component: &component,
        number,
        object: &object,
        sessions: sessions.as_ref(),
        ports: ports.as_deref(),
        hears: hears.as_ref(),
    };
    // A panic of the component, also in a drop, damages its object and nothing else.
    let ended = AssertUnwindSafe(work.until_it_ceases())
        .catch_unwind()
        .await;
    let failure = ended.unwrap_or_else(|panic| Some(Failure::Panicked(text(&*panic))));
    let damage = match &failure {
        Some(Failure::Panicked(text) | Failure::SettingsPanicked(text)) => Some(text.clone()),
        _ => None,
    };
    if let Some(failure) = failure {
        let closed = sessions.as_ref().map(Sessions::indexes);
        if let Some(why) = closed.and_then(|indexes| indexes.log_is_closed()) {
            // The component has failed only because the log takes no more calls.
            shared.log_is_closed(why).await;
        }
        // A logged graph follows the last call first.
        let failed = match shared.world_when_free(at).await {
            // The whole graph has ended, and no component has failed for that.
            Err(RunnerError::StoreFailed(_)) => Ok(()),
            Ok(mut world) => world.fails(at, failure.clone()),
            Err(error) => Err(error),
        };
        if failed.is_err() {
            // A fault of the runner. The controller hears of the failure all the same.
            let _ = shared.world_at_the_end().tells_failure(at, failure);
        }
    }
    tokio::select! {
        biased;
        () = shared.is_broken() => {}
        () = work.until(|world| world.may_leave(at)) => {}
    }
    if let Some(sessions) = &sessions {
        // A load that waited for its end has a session that nothing ends now.
        shared.world_at_the_end().gives_back_its_load(at);
        // The store can still be answering a `begin` or a commit, or have the write of a step.
        sessions.are_over().await;
    }
    // An error here is that the component is not there, and it is.
    let mut world = shared.world_at_the_end();
    let _ = world.work_ended(at, object, its_number, damage);
}

#[derive(Clone, Copy)]
struct Work<'a> {
    shared: &'a Arc<Shared>,
    at: Place,
    component: &'a ComponentId,
    number: u64,
    object: &'a ComponentObject,
    sessions: Option<&'a Sessions>,
    /// The ports and their transforms, which stay as they are while it works.
    ports: Option<&'a Form>,
    /// Who hears of this work, which stays too.
    hears: Option<&'a Arc<Hears>>,
}

impl Work<'_> {
    fn ask<T>(
        &self,
        question: impl FnOnce(&World) -> Result<T, FlowError>,
    ) -> Result<T, RunnerError> {
        Ok(question(&*self.shared.world()?)?)
    }

    fn ask_mut<T, E: Into<RunnerError>>(
        &self,
        action: impl FnOnce(&mut World) -> Result<T, E>,
    ) -> Result<T, RunnerError> {
        action(&mut *self.shared.world()?).map_err(Into::into)
    }

    fn tasks(&self) -> Tasks<'_> {
        Tasks {
            pieces: &self.shared.pieces,
            scope: self.shared.task_scope.as_ref(),
            component: self.component,
        }
    }

    /// The graph's side of the contract for this work.
    fn side(&self) -> Side {
        let owner = Owner::Work(self.number);
        Side::new(self.shared.clone(), (self.at, owner)).heard_by(self.hears.cloned())
    }

    /// Each part of the work has a receiver of its own, so that no wake is lost
    /// between a look at the flow and the wait.
    fn turn(&self) -> Option<watch::Receiver<()>> {
        self.shared.world().ok()?.turn(self.at)
    }

    /// Waits until this holds, or cannot be asked any more.
    async fn until(&self, holds: impl Fn(&World) -> Result<bool, FlowError>) {
        let Some(mut turn) = self.turn() else {
            return;
        };
        while self.ask(&holds).is_ok_and(|holds| !holds) {
            if turn.changed().await.is_err() {
                return;
            }
        }
    }

    /// The same for what held at the last look at the flow with this receiver: the next
    /// look is at the next turn.
    async fn until_later(
        &self,
        mut turn: watch::Receiver<()>,
        holds: impl Fn(&World) -> Result<bool, FlowError>,
    ) {
        while turn.changed().await.is_ok() {
            if !self.ask(&holds).is_ok_and(|holds| !holds) {
                return;
            }
        }
    }

    /// The first branch is asked first at each poll. When it ends, the others
    /// are dropped at the `await` where they are.
    async fn until_it_ceases(&self) -> Option<Failure> {
        tokio::select! {
            biased;
            // The wait ends after a fault of the runner too, which is no clean end.
            () = self.until(|world| world.has_ceased(self.at)) => self.fault(),
            () = self.shared.is_broken() => self.fault(),
            failure = in_turns(self.run(), self.steps(), self.answers()) => Some(failure),
        }
    }

    /// The lock of the flow is poisoned.
    fn fault(&self) -> Option<Failure> {
        let poisoned = self.shared.world().err();
        poisoned.map(|error| Failure::Runner(error.into()))
    }

    // ---- `run`

    /// Calls `run`, and again after a refusal of the switch. It ends only with a
    /// failure.
    async fn run(&self) -> Failure {
        loop {
            let returned = match self.run_once().await {
                Ok(returned) => returned,
                Err(error) => return Failure::Runner(error),
            };
            let how = match returned {
                Ok(()) => RunEnd::Finished,
                Err(error) if matches!(error.as_push(), Some(PushError::SwitchedOff(_))) => {
                    RunEnd::SwitchedOff
                }
                Err(error) => return Failure::Run(error),
            };
            if let Err(error) = self.ask_mut(|world| world.tell_run_returned(self.at, how)) {
                return Failure::Runner(error);
            }
            match how {
                RunEnd::Finished => return pending().await,
                RunEnd::SwitchedOff => self.until(|world| world.is_switched_on(self.at)).await,
            }
            consume_budget().await;
        }
    }

    async fn run_once(&self) -> Result<Result<()>, RunnerError> {
        Ok(match self.object {
            ComponentObject::Source(source) => {
                let run = self.ask_mut(|world| world.begin_run(self.at))?;
                let side = Arc::new(self.side().with_run(run));
                let returned = source.run(&graph_side::outputs(side)).await;
                self.ask_mut(|world| world.end_run(self.at))?;
                returned
            }
            ComponentObject::ContinuousModel(model) => model.run().await,
            ComponentObject::Reaction(reaction) => reaction.run().await,
            ComponentObject::Service(service) => service.run().await,
            ComponentObject::BootstrapProvider(_) => pending().await,
        })
    }

    // ---- Steps

    /// Gives the component each record that the flow lets it take, and new settings
    /// between two of them. It ends only with a failure.
    async fn steps(&self) -> Failure {
        let has_steps = matches!(
            self.object,
            ComponentObject::ContinuousModel(_) | ComponentObject::Reaction(_)
        );
        let Some(mut turn) = self.turn() else {
            return pending().await;
        };
        let side: Arc<dyn GraphSide> = Arc::new(self.side().for_steps());
        let mut at_the_line = AtTheLine::new(self.shared);
        loop {
            turn.borrow_and_update();
            let next = self.ask_mut(|world| {
                let next = world.settings_or_next(self.at, has_steps);
                let waits = match &next {
                    Ok(Next::AtTheLine(waits)) => Some(*waits),
                    _ => None,
                };
                world.keeps_its_number(self.at, &mut at_the_line.number, waits);
                next
            });
            match next {
                Ok(Next::Settings(settings)) => {
                    if let Err(failure) = self.new_settings(settings).await {
                        return failure;
                    }
                }
                Ok(Next::Step(step, heard, record)) => {
                    let turn = turn.clone();
                    if let Err(failure) = self.step(&side, turn, (step, heard), record).await {
                        return failure;
                    }
                    // Steps that never wait leave room for the other tasks.
                    consume_budget().await;
                }
                Ok(Next::Load(load)) => {
                    if let Err(failure) = self.load(&side, load).await {
                        return failure;
                    }
                }
                Ok(Next::Clear(number, index)) => {
                    if let Err(error) = self.clear(number, &index).await {
                        return error;
                    }
                }
                Ok(Next::Wait(time)) => {
                    let ended = async {
                        match time {
                            Some(time) => sleep(time).await,
                            None => pending().await,
                        }
                    };
                    tokio::select! {
                        changed = turn.changed() => if changed.is_err() {
                            return pending().await;
                        },
                        () = ended => {}
                    }
                }
                Ok(Next::AtTheLine(_)) => {
                    if turn.changed().await.is_err() {
                        return pending().await;
                    }
                }
                Err(error) => return Failure::Runner(error),
            }
        }
    }

    /// C6: one step, whole or not at all. When the component must give back the
    /// record meanwhile (A11), the step is dropped at its `await`.
    async fn step(
        &self,
        side: &Arc<dyn GraphSide>,
        turn: watch::Receiver<()>,
        ((ticket, port), heard): ((Ticket, usize), (u64, Option<Arc<Origin>>)),
        record: Record,
    ) -> Result<(), Failure> {
        let id = record.id().clone();
        // Dropped at any `await`, it tells that the step was undone.
        let begins = |hears| StepWatch::begins(hears, (port, heard), &record);
        let mut watch = self.hears.map(begins);
        // The step is dropped before its session, which rolls back then.
        let mut session = None;
        let written = {
            let mut step = pin!(match watch.as_ref().and_then(StepWatch::followed) {
                None => Either::Left(self.call_step(side, record, &mut session)),
                Some(followed) => {
                    let step = self.call_step(side, record, &mut session);
                    Either::Right(Box::pin(followed.scope(step)))
                }
            });
            // A step that does not wait needs nobody who watches the record meanwhile.
            let at_once = poll_fn(|context| Poll::Ready(step.as_mut().poll(context))).await;
            match at_once {
                Poll::Ready(written) => written,
                Poll::Pending => tokio::select! {
                    biased;
                    () = self.until_later(turn, |world| Ok(!world.has(ticket))) => return Ok(()),
                    written = step => written,
                },
            }
        };
        let failed = |error| Failure::Step { record: id, error };
        let writes = match written {
            Ok(writes) => writes,
            Err(error) => {
                let failed = Err(failed(error));
                let closed = self.sessions.map(Sessions::indexes);
                if closed.is_none_or(|indexes| indexes.log_is_closed().is_none()) {
                    StepWatch::ends(&mut watch, None, &failed, None);
                }
                return failed.map(drop);
            }
        };
        let can = |world: &World| Ok(world.has(ticket));
        let origin = StepWatch::sends(&mut watch, &writes);
        let take = move |world: &mut World, writes, session: &mut Option<Session>, _| {
            world.finish((ticket, port), writes, origin, session)
        };
        self.end_step((session, &mut watch), (writes, true), failed, can, take)
            .await
    }

    /// The object answers to the oldest settings that wait. When its work ends before that,
    /// [`World::work_ended`] answers.
    async fn new_settings(&self, settings: Value) -> Result<(), Failure> {
        let hook = self.object.any().settings_changed(settings);
        let (answer, failure) = match AssertUnwindSafe(hook).catch_unwind().await {
            Ok(Ok(())) => (SettingsAnswer::Taken, None),
            Ok(Err(error)) => (SettingsAnswer::Refused(error), None),
            Err(panic) => {
                let failure = Failure::SettingsPanicked(text(&*panic));
                (SettingsAnswer::Panicked, Some(failure))
            }
        };
        let answered = self.ask_mut(|world| world.settings_answered(self.at, answer));
        answered.map_err(Failure::Runner)?;
        failure.map_or(Ok(()), Err)
    }

    /// C6: calls the step inside a session of the index store, when the component
    /// has one. When the step fails or is dropped, its future goes first and the
    /// session is rolled back after it. A step in which a change of the index failed is a failed
    /// step, whatever the component answers: the session can have a half of the change.
    ///
    /// The session is begun into `session`, unless there is one already: the steps of a load
    /// into a logged graph have one together (B2).
    ///
    /// C4: before that the record goes through the transforms of its IN port. What they
    /// remember is a part of the step. When they leave nothing of the record, the step is
    /// done and the component does not see it.
    async fn call_step(
        &self,
        side: &Arc<dyn GraphSide>,
        record: Record,
        session: &mut Option<Session>,
    ) -> Result<StepWrites> {
        let (record, remembered) = match self.received(&record).await? {
            Some((changes, remembered)) if changes.is_empty() => return Ok(remembered),
            Some((changes, remembered)) => (record.with_changes(changes), remembered),
            None => (record, StepWrites::default()),
        };
        if session.is_none() {
            *session = self.session().await?;
        }
        let mut step = graph_side::step(side);
        match self.object {
            ComponentObject::ContinuousModel(model) => model.step(record, &mut step).await?,
            ComponentObject::Reaction(reaction) => reaction.step(record, &mut step).await?,
            _ => {}
        }
        if let Some(sessions) = self.sessions {
            sessions.indexes().require_whole_changes()?;
        }
        let mut writes = graph_side::writes_of(step);
        refuse_maps_of_the_graph(&writes)?;
        writes.state.extend(remembered.state);
        Ok(writes)
    }

    /// The changes of the record after the transforms of its IN port, with what these
    /// remember. None for a record that goes through none: a notice, and what a bootstrap
    /// provider gives (B3).
    async fn received(&self, record: &Record) -> Result<Option<(Changes, StepWrites)>> {
        let Some(ports) = self.ports.filter(|ports| ports.changes(record)) else {
            return Ok(None);
        };
        let of_a_provider = || self.ask(|world| world.has_a_provider(self.at));
        if record.is_notice() || (record.is_starting_data() && of_a_provider()?) {
            return Ok(None);
        }
        let side: Arc<dyn GraphSide> = Arc::new(self.side().for_the_graph());
        let mut step = graph_side::step(&side);
        let changes = ports.received(record, step.state()).await?;
        Ok(Some((changes, graph_side::writes_of(step))))
    }

    async fn session(&self) -> Result<Option<Session>> {
        match self.sessions {
            Some(sessions) => Ok(Some(sessions.clone().begin(self.tasks()).await?)),
            None => Ok(None),
        }
    }

    /// C6: the graph takes the writes of a step and the session of its index: both or neither.
    ///
    /// L1: in a logged graph the flow decides first. When it takes the step, `take` gives the
    /// session, the state and the notices to the write of the step, and nothing cuts that write.
    /// A memory graph has no such write: it commits the session first, and then the graph takes
    /// the step ([`Self::commits`]).
    ///
    /// `can` is asked in the moment in which the step ends. When it says no, the component has
    /// given back the record, and the session is rolled back.
    ///
    /// With `gives` the component can give up its turn once before that
    /// ([`World::gives_a_turn`]).
    ///
    /// In a memory graph `take` gets the time of the commit when somebody hears of the component.
    /// It returns whether the writes were still wanted. A session that it leaves is rolled back.
    ///
    /// L2: in a logged graph the end of a step waits until the store is near enough. Nothing of
    /// the step has happened then, and the session stays open.
    async fn end_step(
        &self,
        (mut session, watch): (Option<Session>, &mut Option<StepWatch>),
        (writes, mut gives): (StepWrites, bool),
        failed: impl FnOnce(Error) -> Failure + Send + 'static,
        can: impl Fn(&World) -> Result<bool, Failure>,
        take: impl FnOnce(
                &mut World,
                StepWrites,
                &mut Option<Session>,
                Option<Duration>,
            ) -> Result<bool, Failure>
            + Send
            + 'static,
    ) -> Result<(), Failure> {
        let at = self.at;
        let mut at_the_line = AtTheLine::new(self.shared);
        let session = loop {
            let waits = {
                let mut world = locked(self.shared)?;
                if gives && world.gives_a_turn(at, &writes) {
                    None
                } else {
                    if !can(&world)? {
                        return Ok(());
                    }
                    if world.can_take(at, &writes).map_err(Failure::Runner)? {
                        if let Some(session) = session.take_if(|_| !world.is_logged()) {
                            let begins = world.commit_begins(at);
                            begins.map_err(|error| Failure::Runner(error.into()))?;
                            break session;
                        }
                        let taken = take(&mut world, writes, &mut session, None);
                        world.leaves_the_line(&mut at_the_line.number);
                        let at = world.looked_at;
                        drop(world);
                        drop(session);
                        StepWatch::ends(watch, Some(at), &taken, None);
                        return taken.map(drop);
                    }
                    let waits = world.step_waits(at, &writes, &mut at_the_line.number);
                    waits.map_err(Failure::Runner)?;
                    // A11: the record can go back in the wait. The line can need the end of this
                    // session for its next write then, so this does not wait for the store alone.
                    Some((self.shared.next_answer(), world.turn(at)))
                }
            };
            gives = false;
            match waits {
                Some((answer, turn)) => {
                    let turn = async {
                        match turn {
                            Some(mut turn) => drop(turn.changed().await),
                            None => pending().await,
                        }
                    };
                    tokio::select! {
                        () = self.shared.has_answered(answer) => {}
                        () = turn => {}
                    }
                }
                None => yield_now().await,
            }
        };
        self.commits(session, watch.take(), writes, failed, take)
            .await
    }

    /// The commit of a step in a memory graph, and then the graph takes the step.
    ///
    /// The two are one piece of work that no stop and no drop can cut
    /// ([`uncut`]), and the world puts off what would take the record of the step
    /// back until the piece has ended ([`World::commit_begins`]).
    async fn commits(
        &self,
        session: Session,
        mut watch: Option<StepWatch>,
        writes: StepWrites,
        failed: impl FnOnce(Error) -> Failure + Send + 'static,
        take: impl FnOnce(
                &mut World,
                StepWrites,
                &mut Option<Session>,
                Option<Duration>,
            ) -> Result<bool, Failure>
            + Send
            + 'static,
    ) -> Result<(), Failure> {
        let commit = Commit::new(self.shared.clone(), self.at);
        let is_heard = self.hears.is_some();
        let piece = uncut(self.tasks(), async move {
            let begun = is_heard.then(Instant::now);
            let (_turn, committed) = StepWatch::commit(watch.as_ref(), session.commit()).await;
            let time = begun.map(|begun| begun.elapsed());
            let mut world = locked(&commit.shared)?;
            let taken = match committed {
                Ok(()) => take(&mut world, writes, &mut None, time),
                Err(error) => Err(failed(error)),
            };
            let ended = commit.ends(&mut world).map_err(Failure::Runner);
            let taken = taken.and_then(|taken| ended.map(|()| taken));
            let at = world.looked_at;
            drop(world);
            StepWatch::ends(&mut watch, Some(at), &taken, time);
            taken.map(drop)
        });
        piece
            .await
            .unwrap_or_else(|panic| Err(Failure::Panicked(panic)))
    }

    /// B6, G6: the component of a memory graph has begun again, and its index is empty before
    /// anything else happens to it.
    async fn clear(&self, number: u64, index: &IndexHandle) -> Result<(), Failure> {
        let session = async {
            let session = self.session().await?;
            index.elements.clear().await?;
            if let Some(archive) = &index.archive {
                archive.clear().await?;
            }
            AccumulatorIndex::clear(&*index.results).await?;
            index.delayed.clear().await?;
            Ok(session)
        };
        let session = session.await.map_err(Failure::Index)?;
        let at = self.at;
        self.end_step(
            (session, &mut None),
            (StepWrites::default(), false),
            Failure::Index,
            |_| Ok(true),
            move |world, _, _, _| {
                let cleared = world.index_cleared(at, number);
                cleared.map_err(Failure::Runner).map(|()| true)
            },
        )
        .await
    }
}

/// A commit that has begun. However it ends, the world hears of it, and does what was
/// put off.
struct Commit {
    shared: Arc<Shared>,
    at: Place,
    goes_on: AtomicBool,
}

impl Commit {
    fn new(shared: Arc<Shared>, at: Place) -> Self {
        let goes_on = AtomicBool::new(true);
        Self {
            shared,
            at,
            goes_on,
        }
    }

    /// In the same moment as the end of the step.
    fn ends(&self, world: &mut World) -> Result<(), RunnerError> {
        self.goes_on.store(false, SeqCst);
        world.commit_ended(self.at)
    }
}

impl Drop for Commit {
    fn drop(&mut self) {
        if self.goes_on.load(SeqCst) {
            if let Ok(mut world) = self.shared.world() {
                let _ = world.commit_ended(self.at);
            }
        }
    }
}

/// Ends with the first of the parts that ends. At each poll another one is the first
/// to go on: a part that is always ready uses up what the runtime gives the task in
/// one poll (the budget of tokio), and would leave nothing for the others.
async fn in_turns<T>(
    one: impl Future<Output = T>,
    two: impl Future<Output = T>,
    three: impl Future<Output = T>,
) -> T {
    let (mut one, mut two, mut three) = (pin!(one), pin!(two), pin!(three));
    let mut first = 0;
    poll_fn(move |context| {
        first += 1;
        for part in first..first + 3 {
            let ended = match part % 3 {
                1 => one.as_mut().poll(context),
                2 => two.as_mut().poll(context),
                _ => three.as_mut().poll(context),
            };
            if ended.is_ready() {
                return ended;
            }
        }
        first %= 3;
        Poll::Pending
    })
    .await
}

fn locked(shared: &Shared) -> Result<Locked<'_>, Failure> {
    shared
        .world()
        .map_err(|error| Failure::Runner(error.into()))
}
