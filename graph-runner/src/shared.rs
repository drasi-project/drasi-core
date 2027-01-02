// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    any::Any,
    hint::spin_loop,
    ops::{Deref, DerefMut},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex, MutexGuard, TryLockError,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use drasi_contracts::{
    contract::GraphTime,
    sync::{MutexExt, Poisoned},
};
use drasi_graph_flow::ComponentId as Place;
use tokio::{
    sync::{watch, Notify},
    time::Instant,
};

use crate::{
    session::Pieces,
    turns::{AtTheLine, InTheQueue, Number},
    watch::{tells_all, Hears, PortNames, Told, Watcher},
    world::{Owner, World},
    GraphClock, RunnerError, TaskScope,
};

/// How often a thread tries to get the lock before it sleeps until it is open: about 20
/// microseconds in all.
const TRIES: u32 = 50;

/// What the runner, the tasks and the graph's sides of the components share.
///
/// No code holds the lock across an `await`: a guard of this lock cannot move
/// between threads, and every future here can, so the compiler refuses it.
///
/// No code of a component runs under the lock, and of the host only its state store and
/// the drop of a [`Trace`](crate::Trace), whose panics are caught there. What else a
/// component or the host gave is dropped after the lock is open again. So only a fault of
/// the runner itself can poison the lock.
pub(crate) struct Shared {
    world: Mutex<World>,
    clock: Clock,
    /// The lock is poisoned. It wakes every task.
    broken: watch::Sender<bool>,
    /// Something happened to the flow. Only who waits until the graph has no work listens.
    moved: watch::Sender<()>,
    /// The line of writes of a logged graph has something to do. Only its task waits for this,
    /// and one call is kept for it when it does not wait yet.
    line: Notify,
    /// The store of a logged graph has answered. Who was refused for it asks again.
    stored: watch::Sender<()>,
    /// The pushes of sources that gave up their turn and are not taken yet.
    pushes: AtomicUsize,
    pub(crate) pieces: Pieces,
    pub(crate) task_scope: Option<TaskScope>,
    watcher: Option<Arc<dyn Watcher>>,
}

impl Shared {
    pub(crate) fn new(
        mut world: World,
        clock: Clock,
        task_scope: Option<TaskScope>,
        watcher: Option<Arc<dyn Watcher>>,
    ) -> Self {
        if let Some(watcher) = &watcher {
            world.is_watched(|ports| Hears::asks(&**watcher, ports, clock.started));
        }
        Self {
            world: Mutex::new(world),
            clock,
            broken: watch::Sender::new(false),
            moved: watch::Sender::new(()),
            line: Notify::new(),
            stored: watch::Sender::new(()),
            pushes: AtomicUsize::new(0),
            pieces: Pieces::default(),
            task_scope,
            watcher,
        }
    }

    pub(crate) fn watches(&self) -> bool {
        self.watcher.is_some()
    }

    /// Asks the watcher who hears of a component with these ports. None without a watcher. The
    /// caller does not hold the lock.
    pub(crate) fn asks(&self, ports: PortNames) -> Option<Arc<Hears>> {
        let watcher = self.watcher.as_ref()?;
        Some(Hears::asks(&**watcher, ports, self.clock.started))
    }

    /// The flow as it is now: every join that waits has counted the time up to
    /// this moment (C5), so nobody sees or changes a flow whose clock is behind.
    pub(crate) fn world(&self) -> Result<Locked<'_>, Poisoned> {
        // The clock can be code of the host, so it is read before.
        let (now, counted) = self.clock.read();
        let mut world = self.locked(self.lock()?);
        // Only the time has moved.
        world.world.tick_to(now.as_millis());
        world.world.looked_at = counted;
        Ok(world)
    }

    /// Waits a moment for the lock without giving up the thread. The lock is held much
    /// shorter than a thread needs to sleep and wake, and some systems hand a lock from
    /// one sleeping thread to the next, so one that sleeps holds up all the others.
    fn lock(&self) -> Result<MutexGuard<'_, World>, Poisoned> {
        for turn in 0..TRIES {
            match self.world.try_lock() {
                Ok(world) => return Ok(world),
                Err(TryLockError::Poisoned(_)) => break,
                Err(TryLockError::WouldBlock) => {}
            }
            for _ in 0..1_u32 << turn.min(6) {
                spin_loop();
            }
        }
        self.world.lock_checked("the flow of the graph")
    }

    /// The same, also after a fault of the runner: for the end of the work of a
    /// component, which must give back the object and answer each call. Nothing there
    /// looks at the flow of the data.
    pub(crate) fn world_at_the_end(&self) -> Locked<'_> {
        self.locked(self.world.lock_recover())
    }

    // ---- The line of writes

    /// The world for the task of the line, also after a fault of the runner: a write that has
    /// begun gets its answer.
    pub(crate) fn world_of_the_line(&self) -> Locked<'_> {
        self.world_at_the_end()
    }

    pub(crate) async fn line_has_more(&self) {
        self.line.notified().await;
    }

    /// The caller does not hold the lock.
    pub(crate) fn tells_that_the_store_went_on(&self) {
        self.stored.send_replace(());
    }

    /// The log refused a call of an index, because it is closed. Returns when the graph has
    /// ended for that (L1).
    pub(crate) async fn log_is_closed(&self, why: &str) {
        loop {
            let answer = {
                let mut world = self.world_of_the_line();
                if world.log_is_closed(why) {
                    break;
                }
                self.next_answer()
            };
            self.has_answered(answer).await;
        }
        self.tells_that_the_store_went_on();
    }

    /// For who holds the lock and was refused: no answer of the store is missed between the
    /// two.
    pub(crate) fn next_answer(&self) -> watch::Receiver<()> {
        self.stored.subscribe()
    }

    pub(crate) async fn has_answered(&self, mut answer: watch::Receiver<()>) {
        tokio::select! {
            // The sender is in `self`, so there is no error.
            _ = answer.changed() => {}
            () = self.is_broken() => {}
        }
    }

    /// The flow when `can` holds now, and always in a memory graph. None: it has to wait.
    #[inline]
    pub(crate) fn world_if(
        &self,
        can: impl Fn(&World) -> Result<bool, RunnerError>,
    ) -> Result<Option<Locked<'_>>, RunnerError> {
        let world = self.world()?;
        Ok(can(&world)?.then_some(world))
    }

    /// L2: a push that was not taken waits behind the others of its source, and this returns when it
    /// may ask. None: the graph refuses it at once.
    pub(crate) async fn queues(&self, at: Place, owner: Owner) -> Option<InTheQueue<'_>> {
        let (source, turn) = self.world().ok()?.queues(at, owner)?;
        let place = InTheQueue {
            shared: self,
            source,
            turn,
        };
        tokio::select! {
            () = place.turn.notified() => {}
            () = self.is_broken() => {}
        }
        Some(place)
    }

    /// L2: returns when a call of the controller has its place on the line, or is refused.
    pub(crate) async fn has_a_place(&self, number: &mut Option<Number>, turn: &Arc<Notify>) {
        loop {
            let answer = {
                let Ok(mut world) = self.world() else {
                    return;
                };
                if world.call_has_its_place(number, turn) {
                    return;
                }
                self.next_answer()
            };
            self.is_told(turn, answer).await;
        }
    }

    /// Who waits at the line looks again: it was told that it is the first, or the store has more.
    pub(crate) async fn is_told(&self, turn: &Notify, answer: watch::Receiver<()>) {
        tokio::select! {
            () = turn.notified() => {}
            () = self.has_answered(answer) => {}
        }
    }

    /// The flow for an action that adds nothing to the line: none may be half done. When one is, the
    /// store has to go on first.
    pub(crate) async fn world_when_free(&self, at: Place) -> Result<Locked<'_>, RunnerError> {
        let (mut at_the_line, turn) = (AtTheLine::new(self), Arc::default());
        loop {
            let answer = {
                let mut world = self.world()?;
                world.require_a_store()?;
                if world.is_free_for(at, &mut at_the_line.number, &turn) {
                    return Ok(world);
                }
                self.next_answer()
            };
            self.is_told(&turn, answer).await;
        }
    }

    fn locked<'a>(&'a self, world: MutexGuard<'a, World>) -> Locked<'a> {
        let unlocked = Unlocked {
            shared: self,
            moments: Vec::new(),
            thrown_away: Vec::new(),
            has_moved: false,
            wakes_the_line: false,
        };
        Locked { world, unlocked }
    }

    /// Waits until no component does or can do anything, and says how many events were told
    /// until that moment.
    pub(crate) async fn is_idle(&self) -> Result<u64, RunnerError> {
        let mut moved = self.moved.subscribe();
        loop {
            moved.borrow_and_update();
            {
                let world = self.world()?;
                // A runner whose store has failed is closed after that, and it is still the cause.
                world.require_a_store()?;
                if world.is_closed() {
                    return Err(RunnerError::Closed);
                }
                if !world.has_work()? && self.pushes.load(SeqCst) == 0 {
                    return Ok(world.events_told());
                }
            }
            tokio::select! {
                // The sender is in `self`, so there is no error.
                _ = moved.changed() => {}
                () = self.is_broken() => {}
            }
        }
    }

    fn tells_that_it_moved(&self) {
        if self.moved.receiver_count() > 0 {
            self.moved.send_replace(());
        }
    }

    /// A push goes on for as long as this lives.
    pub(crate) fn push_goes_on(&self) -> PushGoesOn<'_> {
        self.pushes.fetch_add(1, SeqCst);
        PushGoesOn(self)
    }

    pub(crate) fn now(&self) -> GraphTime {
        self.clock.now()
    }

    /// Ends when the lock is poisoned.
    pub(crate) async fn is_broken(&self) {
        // The sender is in `self`, so this ends with no error.
        let _ = self.broken.subscribe().wait_for(|broken| *broken).await;
    }
}

pub(crate) struct PushGoesOn<'a>(&'a Shared);

impl Drop for PushGoesOn<'_> {
    fn drop(&mut self) {
        self.0.pushes.fetch_sub(1, SeqCst);
        self.0.tells_that_it_moved();
    }
}

/// The lock of the flow. What the flow threw away is dropped after the lock is
/// open again: it can be large, and it can be code of the host or of a component. The
/// watcher, which is code of the host, hears then what has happened.
pub(crate) struct Locked<'a> {
    // The fields are dropped in this order.
    world: MutexGuard<'a, World>,
    unlocked: Unlocked<'a>,
}

struct Unlocked<'a> {
    shared: &'a Shared,
    moments: Vec<Told>,
    thrown_away: Vec<Box<dyn Any + Send>>,
    /// Whoever had the lock could change the flow.
    has_moved: bool,
    wakes_the_line: bool,
}

impl Deref for Locked<'_> {
    type Target = World;

    fn deref(&self) -> &World {
        &self.world
    }
}

impl DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut World {
        self.unlocked.has_moved = true;
        &mut self.world
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        self.unlocked.thrown_away = self.world.thrown_away();
        // The line looks after one that may not come.
        let has_a_guest = self.world.tells_the_first();
        self.unlocked.wakes_the_line = self.world.wakes_the_line() || has_a_guest;
        if let Some(moments) = self.world.moments() {
            self.unlocked.moments = moments;
        }
    }
}

impl Unlocked<'_> {
    /// Most locks have nothing to tell, and a graph without a watcher never has.
    #[inline(never)]
    fn tells(&mut self) {
        if let Some(watcher) = &self.shared.watcher {
            tells_all(std::mem::take(&mut self.moments), &**watcher);
        }
    }
}

impl Drop for Unlocked<'_> {
    fn drop(&mut self) {
        if !self.moments.is_empty() {
            self.tells();
        }
        for thing in self.thrown_away.drain(..) {
            drop_caught(thing);
        }
        if self.shared.world.is_poisoned() {
            self.shared.broken.send_replace(true);
        }
        if self.wakes_the_line {
            self.shared.line.notify_one();
        }
        if self.has_moved {
            self.shared.tells_that_it_moved();
        }
    }
}

/// Drops what the host or a component gave. A panic of that drop ends here.
pub(crate) fn drop_caught<T>(thing: T) {
    let _ = catch_unwind(AssertUnwindSafe(|| drop(thing)));
}

/// The Graph Time (C8). It never goes back.
///
/// It counts with the clock of tokio, and stands still when that one is paused.
/// When the clock of the system is ahead of the count, it goes forward to that clock. With
/// a clock of the host it does not count: it is the latest time that this clock has said.
pub(crate) struct Clock {
    started: Instant,
    at: GraphTime,
    outside: Outside,
    /// How far the clock outside has run ahead of the count, or of `at` for a clock of the
    /// host, in milliseconds.
    ahead: AtomicU64,
}

/// What moves the Graph Time forward from the outside.
enum Outside {
    Nothing,
    /// The clock of the system, and the time of the count at its last reading, in
    /// nanoseconds.
    System(AtomicU64),
    /// Code of the host.
    Host(GraphClock),
}

/// The clock of the system is read again when the count has gone on for this long, in
/// nanoseconds: the Graph Time has milliseconds, and each look at the flow asks for it.
const SYSTEM_IS_GOOD_FOR: u64 = 1_000_000;

impl Outside {
    /// `counted` is how long the clock has counted, in nanoseconds.
    fn read(&self, counted: u64) -> Option<GraphTime> {
        match self {
            Self::Nothing => None,
            Self::System(last) => {
                // A count that stands still says nothing of the time that has passed.
                let since = counted.wrapping_sub(last.load(SeqCst));
                if (1..SYSTEM_IS_GOOD_FOR).contains(&since) {
                    return None;
                }
                last.store(counted, SeqCst);
                Some(of_the_system())
            }
            Self::Host(clock) => catch_unwind(AssertUnwindSafe(|| clock())).ok(),
        }
    }
}

impl Clock {
    /// A start without a clock is a clock of its own: nothing outside moves it.
    ///
    /// C8: `reached` is the time that the graph has had already, and this begins no earlier.
    pub(crate) fn new(
        start: Option<GraphTime>,
        outside: Option<GraphClock>,
        reached: GraphTime,
    ) -> Self {
        let outside = match (start, outside) {
            // Nothing was read yet, so the first reading is not left out: the last one is as
            // old as one that is not good any more.
            (None, None) => Outside::System(AtomicU64::new(SYSTEM_IS_GOOD_FOR.wrapping_neg())),
            (Some(_), None) => Outside::Nothing,
            (_, Some(clock)) => Outside::Host(clock),
        };
        let clock = Self {
            started: Instant::now(),
            at: start.unwrap_or_default().max(reached),
            outside,
            ahead: AtomicU64::new(0),
        };
        clock.now();
        clock
    }

    pub(crate) fn now(&self) -> GraphTime {
        self.read().0
    }

    /// The Graph Time, and how long this clock has counted, in nanoseconds.
    fn read(&self) -> (GraphTime, u64) {
        let elapsed = self.started.elapsed();
        let nanoseconds = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        let counted = match &self.outside {
            Outside::Host(_) => self.at,
            Outside::Nothing | Outside::System(_) => self.at + elapsed,
        };
        let mut ahead = self.ahead.load(SeqCst);
        if let Some(outside) = self.outside.read(nanoseconds) {
            let is_ahead = outside.as_millis().saturating_sub(counted.as_millis());
            if is_ahead > ahead {
                ahead = self.ahead.fetch_max(is_ahead, SeqCst).max(is_ahead);
            }
        }
        let now = GraphTime::from_millis(counted.as_millis().saturating_add(ahead));
        (now, nanoseconds)
    }
}

fn of_the_system() -> GraphTime {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    GraphTime::default() + now.unwrap_or_default()
}
