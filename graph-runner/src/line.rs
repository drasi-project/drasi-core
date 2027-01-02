// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one line of writes of a logged graph (L1): the task that gives each step of the graph
//! to its log, whole and in the order in which the steps happened.
//!
//! The flow puts a write on its line and gives out one at a time. This task takes it under the
//! lock of the world, makes its rows and gives them to the log without the lock, and says then,
//! under the lock again, that the store has the write. So no code waits for a disk under the
//! lock, and the log needs no lock of its own: only this task writes to it.
//!
//! **The store has a write** when [`GraphLog::stored_through`] has reached its number, and not
//! when [`GraphLog::write`] returns: a log can apply a write and sync it later. Until then the
//! write stays on the line, so what a crash can take away is never more than `stepsBehind`
//! steps (L2).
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
//! line has something for it. At its end nobody of the runner has the log any more, also when the
//! host keeps the runner.

use std::{fmt, panic::AssertUnwindSafe, sync::Arc};

use drasi_contracts::contract::{ComponentId, GraphTime};
use drasi_core_types::interface::{GraphLog, GraphLogError};
use futures_util::FutureExt;
use tokio::time::Instant;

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

/// Stores the steps of the graph until the runner is closed and has none left, or the store
/// fails. `number` is that of the last write that the log has now, and `form` is the one for what
/// it has.
pub(crate) async fn line(
    shared: Arc<Shared>,
    log: Arc<dyn GraphLog>,
    mut number: u64,
    mut form: StoredForm,
) {
    loop {
        let next = {
            let mut world = shared.world_of_the_line();
            if world.line_has_ended() {
                world.lets_go_of_the_log();
                return;
            }
            world.next_write()
        };
        let Some(next) = next else {
            shared.line_has_more().await;
            continue;
        };
        number += 1;
        // The clock can be code of the host, so it is read without the lock. The line has the
        // write by now, so this is no earlier than any time that was told before that.
        let told = shared.now();
        // The number of the flow: that of the log goes on over the processes.
        let of_the_flow = next.write.number;
        let began = shared.watches().then(Instant::now);
        // The log is code of the host. The line has no other way to go on after a panic of it
        // than after an error.
        let stored = AssertUnwindSafe(store(&*log, &mut form, number, told, next)).catch_unwind();
        let stored = stored.await.unwrap_or_else(|panic| {
            let text = format!("a panic of the store: {}", text(&*panic));
            Err(Arc::new(GraphLogError::Closed(text)))
        });
        let mut world = shared.world_of_the_line();
        let made = match stored {
            Ok(()) => world.stored(of_the_flow, began.map(|began| began.elapsed())),
            Err(cause) => {
                world.store_failed(of_the_flow, cause);
                None
            }
        };
        drop(world);
        shared.tells_that_the_store_went_on();
        if let Some(made) = made {
            made.answers(Ok(()));
        }
    }
}

async fn store(
    log: &dyn GraphLog,
    form: &mut StoredForm,
    number: u64,
    told: GraphTime,
    next: ToStore,
) -> Result<(), Cause> {
    let rows = form.write(number, &next.write, told, &next.names, next.epochs);
    let mut rows = rows.map_err(|error| -> Cause { Arc::new(error) })?;
    let failed = |error: GraphLogError| -> Cause { Arc::new(error) };
    if let Some(With {
        session,
        erasure,
        data,
    }) = next.with
    {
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
    } else {
        log.write(rows).await.map_err(failed)?;
    }
    if log.stored_through() < number {
        log.stored(number).await.map_err(failed)?;
    }
    Ok(())
}
