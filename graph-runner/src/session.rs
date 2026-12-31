// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The session of an index store around one step (C6), and work that nothing can
//! cut.

use std::{
    any::Any,
    future::Future,
    panic::AssertUnwindSafe,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc,
    },
};

use drasi_contracts::contract::{ComponentId, Error, Result};
use drasi_core_types::interface::SessionGuard;
use futures_util::{future::BoxFuture, FutureExt};
use tokio::sync::{oneshot, watch, Mutex, OwnedMutexGuard};

use crate::{index::Indexes, TaskScope};

/// Counts what has not ended, so that somebody can wait for the end of all of it: the tasks of
/// a runner, or the erasures of a component.
#[derive(Clone, Default)]
pub(crate) struct Pieces(Arc<watch::Sender<usize>>);

/// One that has not ended.
pub(crate) struct Piece(Pieces);

impl Pieces {
    pub(crate) fn one(&self) -> Piece {
        self.0.send_modify(|count| *count += 1);
        Piece(self.clone())
    }

    /// Every one has ended.
    pub(crate) async fn have_ended(&self) {
        // The sender is in `self`, so this ends with no error.
        let _ = self.0.subscribe().wait_for(|count| *count == 0).await;
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        self.0
             .0
            .send_modify(|count| *count = count.saturating_sub(1));
    }
}

/// What a task for the work of one component needs.
#[derive(Clone, Copy)]
pub(crate) struct Tasks<'a> {
    pub(crate) pieces: &'a Pieces,
    pub(crate) scope: Option<&'a TaskScope>,
    pub(crate) component: &'a ComponentId,
}

/// Does this work to its end, also when the caller is dropped at the `await`.
///
/// The work is done here when it does not have to wait. Otherwise a task of its
/// own goes on with it from where it is: there is no `await` between the two. That task
/// is in the scope of the component, as the caller is.
///
/// # Errors
///
/// Returns the message of a panic of the work.
pub(crate) async fn uncut<T: Send + 'static>(
    tasks: Tasks<'_>,
    work: impl Future<Output = T> + Send + 'static,
) -> Result<T, String> {
    let mut work = AssertUnwindSafe(work).catch_unwind().boxed();
    let ended = match ((&mut work).now_or_never(), tasks.scope) {
        (Some(ended), _) => ended,
        (None, None) => in_a_task(tasks.pieces, work).await?,
        (None, Some(scope)) => {
            let (sender, ended) = oneshot::channel();
            let work = async move { drop(sender.send(work.await)) };
            in_a_task(tasks.pieces, scope(tasks.component, work.boxed())).await?;
            let lost = "the scope of the task did not do its work to the end";
            ended.await.map_err(|_| lost.to_owned())?
        }
    };
    ended.map_err(|panic| text(&*panic))
}

async fn in_a_task<T: Send + 'static>(
    pieces: &Pieces,
    work: BoxFuture<'static, T>,
) -> Result<T, String> {
    // The piece is the last to go, also when the task never had a turn.
    let task = (work, pieces.one());
    let work = async move {
        let (work, _piece) = task;
        work.await
    };
    tokio::spawn(work).await.map_err(|error| error.to_string())
}

/// The message of a panic.
pub(crate) fn text(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<&str>().map(ToString::to_string);
    text.or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned())
}

/// Gives the sessions of the indexes of one component, one at a time.
#[derive(Clone)]
pub(crate) struct Sessions {
    indexes: Arc<Indexes>,
    /// A session that was dropped while it began or ended has its turn until it
    /// is over, and so has one that is on the line of writes.
    turn: Arc<Mutex<()>>,
    /// The store has not answered a `begin`.
    begins: Arc<AtomicBool>,
    /// The session is on the line of writes.
    commits: Arc<AtomicBool>,
    /// The writes of the line that erase the component.
    erasures: Pieces,
}

/// Takes the mark away when it is dropped, also after a panic.
struct Mark(Arc<AtomicBool>);

impl Mark {
    fn sets(&self) {
        self.0.store(true, SeqCst);
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        self.0.store(false, SeqCst);
    }
}

/// An open session. It is rolled back when it is dropped, and only then the next
/// one can begin. After the write that ended it there is nothing to roll back.
pub(crate) struct Session {
    // The fields are dropped in this order.
    guard: SessionGuard,
    commits: Mark,
    turn: OwnedMutexGuard<()>,
}

/// A write of the line that erases a component. Until it is dropped, no new session of the
/// component begins: the log refuses the write while one is open.
pub(crate) struct Erasure {
    turn: Arc<Mutex<()>>,
    _is_on_the_line: Piece,
}

impl Erasure {
    /// Waits for the end of the session that was open when the component began again: its
    /// step has lost its record, and is dropped.
    pub(crate) async fn turn(&self) -> OwnedMutexGuard<()> {
        self.turn.clone().lock_owned().await
    }
}

impl Sessions {
    pub(crate) fn new(indexes: Arc<Indexes>) -> Self {
        Self {
            indexes,
            turn: Arc::default(),
            begins: Arc::default(),
            commits: Arc::default(),
            erasures: Pieces::default(),
        }
    }

    pub(crate) fn indexes(&self) -> &Arc<Indexes> {
        &self.indexes
    }

    pub(crate) fn erasure(&self) -> Erasure {
        Erasure {
            turn: self.turn.clone(),
            _is_on_the_line: self.erasures.one(),
        }
    }

    /// Waits for the session before it, which can be on the line of writes. The begin itself is
    /// not cut: that could leave a session that nobody ends.
    pub(crate) async fn begin(self, tasks: Tasks<'_>) -> Result<Session> {
        self.erasures.have_ended().await;
        let turn = self.turn.lock_owned().await;
        let begun = uncut(tasks, async move {
            let begins = Mark(self.begins);
            begins.sets();
            let guard = SessionGuard::begin(self.indexes).await?;
            let commits = Mark(self.commits);
            Ok(Session {
                guard,
                commits,
                turn,
            })
        });
        begun.await.unwrap_or_else(|panic| Err(panicked(&panic)))
    }

    pub(crate) fn begins(&self) -> bool {
        self.begins.load(SeqCst)
    }

    pub(crate) fn commits(&self) -> bool {
        self.commits.load(SeqCst)
    }

    /// The store has answered everything that was asked of it, and no session is open.
    pub(crate) async fn are_over(&self) {
        drop(self.turn.lock().await);
    }
}

impl Session {
    /// The flow has taken the step, and the write of the step ends the session.
    pub(crate) fn goes_onto_the_line(&self) {
        self.commits.sets();
    }

    /// The end of the session in a memory graph. Nothing can begin a session until the answer is
    /// dropped. An error has rolled the session back.
    pub(crate) async fn commit(self) -> (OwnedMutexGuard<()>, Result<()>) {
        let committed = AssertUnwindSafe(self.guard.commit()).catch_unwind().await;
        let committed = match committed {
            Ok(committed) => committed.map_err(Error::from),
            Err(panic) => Err(panicked(&text(&*panic))),
        };
        (self.turn, committed)
    }
}

fn panicked(text: &str) -> Error {
    Error::permanent(format!("a panic of the index store: {text}"))
}
