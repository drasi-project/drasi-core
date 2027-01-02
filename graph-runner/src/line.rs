// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one line of writes of a logged graph (L1): the task that gives each step of the graph
//! to its log, whole and in the order in which the steps happened.
//!
//! The flow puts a write on its line. This task takes it under the lock of the world, makes its
//! rows and gives them to the log without the lock, and says later, under the lock again, that
//! the store has the write. So no code waits for a disk under the lock, and the log needs no lock
//! of its own: only this task writes to it.
//!
//! **The store has a write** when [`GraphLog::stored_through`] has reached its number, and not
//! when [`GraphLog::write`] returns: a log can apply a write and sync it later. Until then the
//! write stays on the line, so what a crash can take away is never more than `stepsBehind`
//! steps (L2).
//!
//! **One sync is for many writes.** While the store syncs, this task applies the next writes. When
//! the sync has ended, the next one begins at once, for all that is applied by then. So nobody
//! waits for a group to fill, and a write that is alone has its own sync. With `stepsBehind` 0 or
//! 1 each one is alone, because no second write comes onto the line before its answer.
//!
//! **All of a step is one write** (C6, L1): the open session of the index of its component, the
//! rows of the flow, and then what the step changed in the state and the notices of the
//! component. The flow has the step already, so nothing of the component can cut the write.
//! The session of the task is over, and the next one of the component can begin, when the log
//! has applied the write, and that is before the log says that the write is stored.
//!
//! **The time of a write** (C8) is the Graph Time at which this task takes it, so the store has
//! with every write the latest time that anybody was told before. A new process begins no
//! earlier.
//!
//! The task sleeps until there is a write: the end of each look at the world wakes it when the
//! line has something for it, or when a push or a call has its turn. Who has the first turn may not
//! come, and the line passes over him then ([`crate::turns`]). At its end nobody of the runner has
//! the log any more, also when the host keeps the runner.

use std::{
    any::Any, collections::VecDeque, fmt, future::Future, panic::AssertUnwindSafe, pin::pin,
    sync::Arc, time::Duration,
};

use drasi_contracts::contract::{ComponentId, GraphTime};
use drasi_core_types::interface::{GraphLog, GraphLogError};
use futures_util::{
    future::{Fuse, FusedFuture},
    FutureExt,
};
use tokio::{
    select,
    time::{sleep, Instant},
};

use crate::{
    session::text,
    shared::Shared,
    stored_form::StoredForm,
    world::{Cause, ToStore, With},
};

/// The log of a logged graph, and how far the graph may be ahead of it.
#[derive(Clone)]
pub struct LogOptions {
    /// The open log of the graph. The graph goes on from what it has, and nobody else writes to
    /// it.
    pub log: Arc<dyn GraphLog>,
    /// L2: `stepsBehind`, how many steps the store may be behind the graph. With 0 each step is
    /// stored as it happens, and nothing else happens until it is. It is a choice of this
    /// process: the one before can have had another.
    pub steps_behind: usize,
}

impl fmt::Debug for LogOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogOptions")
            .field("steps_behind", &self.steps_behind)
            .finish_non_exhaustive()
    }
}

/// L2: how far the store of a logged graph is behind, at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineNow {
    /// The most steps that the store may be behind ([`LogOptions::steps_behind`]).
    pub steps_behind: usize,
    /// The steps that the store does not have yet. With `steps_behind` 0 this is 1 in the
    /// middle of a step.
    pub not_stored: usize,
    /// The components whose work waits for the store. This is no error and no state of a
    /// component.
    pub waiting: Vec<ComponentId>,
    /// A call of the controller waits: it was refused with
    /// [`RunnerError::WaitsForTheStore`](crate::RunnerError::WaitsForTheStore), or it was taken
    /// and has a part to do.
    pub call_waits: bool,
}

/// A write that this task has taken and not answered.
struct Taken {
    /// The number in the log, which goes on over the processes.
    number: u64,
    of_the_flow: u64,
    /// None: nobody hears how long the store takes.
    began: Option<Instant>,
}

/// How long the line waits for who has the first turn, when nothing else happens. Code of the host can
/// keep him from coming for long. A thread that is only busy comes sooner than this.
const PATIENCE: Duration = Duration::from_millis(10);

/// Stores the steps of the graph until the runner is closed and has none left, or the store
/// fails. `number` is that of the last write that the log has now, and `form` is the one for what
/// it has.
pub(crate) async fn line(
    shared: Arc<Shared>,
    log: Arc<dyn GraphLog>,
    mut number: u64,
    form: StoredForm,
) {
    // The write that is being applied has it.
    let mut form = Some(form);
    // What is applied, the oldest first. The store does not have it yet.
    let mut applied = VecDeque::<Taken>::new();
    // No call of the log is dropped before its end: nobody would know whether it has the write.
    let mut applying = pin!(Fuse::terminated());
    let mut syncing = pin!(Fuse::terminated());
    loop {
        if let Some(rows) = form.take() {
            let next = {
                let mut world = shared.world_of_the_line();
                if world.line_has_ended() {
                    break;
                }
                world.next_write()
            };
            if let Some(next) = next {
                number += 1;
                let write = Taken {
                    number,
                    of_the_flow: next.write.number,
                    began: shared.watches().then(Instant::now),
                };
                // The clock can be code of the host, so it is read without the lock. The line has
                // the write by now, so this is no earlier than any time that was told before that.
                let told = shared.now();
                applying.set(applies(&*log, rows, write, told, next).fuse());
            } else {
                form = Some(rows);
            }
        }
        if let Some(last) = applied.back().filter(|_| syncing.is_terminated()) {
            syncing.set(syncs(&*log, last.number).fuse());
        }
        let is_to_come = match form.is_some() && syncing.is_terminated() {
            true => shared.world_of_the_line().who_is_to_come(),
            false => None,
        };
        let stored = select! {
            biased;
            stored = &mut syncing => stored,
            (write, done) = &mut applying => done.map(|(rows, stored)| {
                form = Some(rows);
                applied.push_back(write);
                stored
            }),
            () = shared.line_has_more(), if form.is_some() => continue,
            () = sleep(PATIENCE), if is_to_come.is_some() => {
                if let Some(number) = is_to_come {
                    shared.world_of_the_line().passes_over(number);
                }
                continue;
            }
        };
        match stored {
            Ok(through) => answers(&shared, &mut applied, through),
            Err(cause) => {
                shared.world_of_the_line().store_failed(cause);
                shared.tells_that_the_store_went_on();
                break;
            }
        }
    }
    while !(applying.is_terminated() && syncing.is_terminated()) {
        select! {
            _ = &mut applying => {}
            _ = &mut syncing => {}
        }
    }
    shared.world_of_the_line().lets_go_of_the_log();
}

/// The store has the writes up to this number of the log. Each gets its answer, in its order.
fn answers(shared: &Shared, applied: &mut VecDeque<Taken>, through: u64) {
    let stored = applied.partition_point(|write| write.number <= through);
    if stored == 0 {
        return;
    }
    let writes = applied.drain(..stored);
    let writes = writes.map(|it| (it.of_the_flow, it.began.map(|began| began.elapsed())));
    let made = shared.world_of_the_line().stored(writes);
    shared.tells_that_the_store_went_on();
    for made in made {
        made.answers(Ok(()));
    }
}

/// Applies a write. Returns the form for the next one, and how far the store is now: a log can
/// have a write as soon as it is applied.
async fn applies(
    log: &dyn GraphLog,
    mut form: StoredForm,
    write: Taken,
    told: GraphTime,
    next: ToStore,
) -> (Taken, Result<(StoredForm, u64), Cause>) {
    let stored = caught(async {
        apply(log, &mut form, write.number, told, next).await?;
        Ok(log.stored_through())
    });
    let stored = stored.await;
    (write, stored.map(|through| (form, through)))
}

/// Waits until the store has this write, and returns how far it is then.
async fn syncs(log: &dyn GraphLog, number: u64) -> Result<u64, Cause> {
    caught(async {
        log.stored(number)
            .await
            .map_err(|error| -> Cause { Arc::new(error) })
    })
    .await
}

/// The log is code of the host. The line has no other way to go on after a panic of it than
/// after an error.
async fn caught<T>(call: impl Future<Output = Result<T, Cause>>) -> Result<T, Cause> {
    let ended = AssertUnwindSafe(call).catch_unwind().await;
    ended.unwrap_or_else(|panic: Box<dyn Any + Send>| {
        let text = format!("a panic of the store: {}", text(&*panic));
        Err(Arc::new(GraphLogError::Closed(text)))
    })
}

async fn apply(
    log: &dyn GraphLog,
    form: &mut StoredForm,
    number: u64,
    told: GraphTime,
    next: ToStore,
) -> Result<(), Cause> {
    let rows = form.write(number, &next.write, told, &next.names, next.epochs);
    let mut rows = rows.map_err(|error| -> Cause { Arc::new(error) })?;
    let failed = |error: GraphLogError| -> Cause { Arc::new(error) };
    let Some(With {
        session,
        erasure,
        data,
    }) = next.with
    else {
        return log.write(rows).await.map_err(failed);
    };
    data.write(session.is_some(), &mut rows)
        .map_err(|error| -> Cause { Arc::new(error) })?;
    // The log refuses to erase a component whose session is open.
    let turn = match &erasure {
        Some(erasure) => Some(erasure.turn().await),
        None => None,
    };
    log.write(rows).await.map_err(failed)?;
    // The next session of the component begins from here on.
    drop((session, turn, erasure));
    Ok(())
}
