// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the runner tells of the data while it moves: the [`Moment`]s, and the one
//! [`Watcher`] that hears them.

use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::Duration,
};

use drasi_contracts::contract::{Change, Changes, ComponentId, PushError, Record, RecordId};
use tokio::time::Instant;

use crate::shared::Shared;

/// Hears what happens to the data of a graph ([`Options::watcher`](crate::Options::watcher)),
/// to count it and to time it.
///
/// **Where it is called.** On the task that did the work, after the lock of the graph is open.
/// So it may ask the [`Runner`](crate::Runner) anything, and what it asks is as new as the
/// moment or newer. Several tasks can call it at the same time. The work of that task waits
/// for it, so it must be quick and never block.
///
/// **The order.** The moments of one call come in the order in which they happened. So do all
/// moments of the work of one component: its [`Moment::StepBegan`], what the step did, and its
/// [`Moment::StepEnded`]. A source that pushes from several tasks at once has the order of
/// each task only. What another component did to it ([`Moment::PlaceLost`],
/// [`Moment::Slow`], and a [`Moment::LoadEnded`] that is not `Done`) comes on the task of that
/// one or of the controller, and has no order with its own work.
///
/// **A counter.** No moment has a number that the runner keeps, because these begin at 0 again
/// with a new epoch (B7). Each has the increase, and it is told by the code that moves the
/// number. So a sum of them only goes up, and between two moments at which the component
/// begins again it grows as the number of the runner does. One number moves without a moment:
/// [`InPortNow::position`](crate::InPortNow::position) of a component that starts at a new
/// place, because it processed nothing there.
///
/// **A panic** of it ends in the runner. That one moment is lost, the next ones come, and the
/// graph goes on.
///
/// After [`Runner::close`](crate::Runner::close) has returned no component works, so no work
/// is told. A task that a component left behind can still have a push refused
/// ([`Refusal::NotRunning`]).
pub trait Watcher: Send + Sync {
    /// This has happened.
    fn sees(&self, moment: Moment);
}

/// One thing that happened to the data. It names a component by its lasting id and a port by
/// its name, and carries no data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moment {
    /// C6: the graph has taken a push of a source, whole. A [`Moment::Sent`] for each of its
    /// records follows at once, so count the records and the changes in one of the two. In a
    /// logged graph the source hears of it later, when the store has the push (L3). When the
    /// store fails before that, nothing more is told of this push.
    Pushed {
        /// The source.
        component: ComponentId,
        /// The OUT port, when the push has one record. None for a push with several, and for
        /// one with none: it wrote the state only.
        port: Option<Arc<str>>,
        /// How many records it has, one for an OUT port at most.
        records: u64,
        /// The changes of all of them.
        changes: ChangeCounts,
    },
    /// F3, C3: a push was refused, and nothing of it is kept: one of a source, or one that a
    /// step made. The step can go on, and push again.
    ///
    /// The contract itself refuses some pushes before the graph hears of them, and those are
    /// not here: a second push to one port in one step, and a value that cannot be written.
    PushRefused {
        /// The component that pushed.
        component: ComponentId,
        /// The OUT port that it is about. It is always one that the component declares, so
        /// it can be a label. None when the refusal is about no single port, for
        /// [`Refusal::NoSuchPort`], and for [`Refusal::NotRunning`].
        port: Option<Arc<str>>,
        /// Why.
        reason: Refusal,
    },
    /// L1: the log of a logged graph has one more write, so one more step of the graph is safe.
    /// It is about the graph, and names no component. What waited for the write hears so after
    /// this. A memory graph has no such moment.
    Stored {
        /// L2: how many steps the log does not have yet.
        not_stored: usize,
        /// How long the log took, from the moment in which it got the write.
        took: Duration,
    },
    /// C2: one record is in the buffer of an OUT port, once for all of its readers. This is
    /// the increase of [`OutPortNow::sent`](crate::OutPortNow::sent) by one. A push with no
    /// changes sends no record. A notice is not here ([`Moment::NoticeDue`]).
    Sent {
        /// The component that sent it: a source, or a continuous model in a step.
        component: ComponentId,
        /// Its OUT port.
        port: Arc<str>,
        /// The changes, as every reader gets them.
        changes: ChangeCounts,
    },
    /// C5: the join of a component has taken a record from the buffer of a sender, and it now
    /// waits for its step. A component that gives back what it took takes it again, so this
    /// can come more than once for a record. Whether the record is late is not known yet: an
    /// earlier one can still be processed before it.
    Taken {
        /// The reader.
        component: ComponentId,
        /// Its IN port, or its port for notices.
        port: Arc<str>,
        /// C10: the record is a notice of the component.
        notice: bool,
    },
    /// A step begins: the component gets this record, unless the transforms of its IN port
    /// leave nothing of it (C4). Exactly one [`Moment::StepEnded`] follows. A step that is
    /// tried again is another step. Starting data has no such moment ([`Moment::LoadWentOn`]).
    StepBegan {
        /// The component.
        component: ComponentId,
        /// The IN port of the record, or the port for notices.
        port: Arc<str>,
        /// The record. Its id names the sender, and the records that caused it (C9).
        record: RecordId,
        /// C10: the record is a notice of the component.
        notice: bool,
        /// C5: the component has processed a record with a later Source Time. It is only told
        /// here: count it in [`Moment::Processed`].
        late: bool,
        /// How many changes the record has, before the transforms of the IN port (C4).
        changes: u64,
    },
    /// C6: the component has processed a record, and the graph has all of the step. It comes
    /// once for a record, however often the step was tried. The [`Moment::Sent`] of what the
    /// step sent follow at once.
    ///
    /// Without `notice` this is the increase of
    /// [`InPortNow::position`](crate::InPortNow::position) by one, and with `late` it is the
    /// increase of [`ComponentFlow::late`](crate::ComponentFlow::late) by one, also for a
    /// notice. A component that lost its place and begins again (S3, B6) can never get to a
    /// record, and what it had processed is not taken back here.
    Processed {
        /// The component.
        component: ComponentId,
        /// The IN port of the record, or the port for notices.
        port: Arc<str>,
        /// C10: the record is a notice of the component.
        notice: bool,
        /// C5: the component had processed a record with a later Source Time.
        late: bool,
        /// B4: whether the component had a step for it. When not, its starting data had the
        /// record already, so the component never saw it, and no step began or ended.
        step: bool,
        /// How many changes the record has, before the transforms of the IN port (C4).
        changes: u64,
    },
    /// The step has ended, in one way or another. The time is from the moment before the
    /// first transform of the IN port until the graph has the step, with every wait for a store
    /// and a commit in it.
    StepEnded {
        /// The component.
        component: ComponentId,
        /// The port of [`Moment::StepBegan`].
        port: Arc<str>,
        /// The record.
        record: RecordId,
        /// C10: the record is a notice of the component.
        notice: bool,
        /// How.
        outcome: StepOutcome,
        /// How long it took.
        took: Duration,
        /// How long the index store of the component took to commit the step or to refuse
        /// that. None when it has no index store, and when the step did not come so far. In a
        /// logged graph always None: the step ends when the graph has it, and the store gets
        /// it later.
        commit: Option<Duration>,
    },
    /// C10: a notice that the component asked for is due, and it is on its way to it. The
    /// component then takes and processes it as a record with the mark `notice`. No other
    /// component hears of a notice, and it is no [`Moment::Pushed`] and no [`Moment::Sent`].
    NoticeDue {
        /// The component that asked for it, and gets it.
        component: ComponentId,
        /// The port for notices.
        port: Arc<str>,
    },
    /// S4: the component is slow: it has not processed the oldest record of a full buffer. It
    /// comes once, and again only after it had processed everything of that sender. With
    /// [`Event::IsSlow`](crate::Event::IsSlow).
    Slow(ReaderOf),
    /// S3: the component has lost its place at this input. It comes once for one loss, at the
    /// loss, whether the component works or not: not again when its next start fails for it
    /// (G9).
    PlaceLost(ReaderOf),
    /// S8: the buffer of an OUT port has another size.
    Resized {
        /// The component.
        component: ComponentId,
        /// Its OUT port.
        port: Arc<str>,
        /// The most records that the buffer holds from now on.
        size: u64,
    },
    /// B2, B3: the component begins to load its starting data. Exactly one
    /// [`Moment::LoadEnded`] follows, and a [`Moment::LoadWentOn`] for each part.
    LoadBegan {
        /// The component.
        component: ComponentId,
    },
    /// B2: the component has processed a part of its starting data. This is no
    /// [`Moment::Processed`]: starting data has no place in a buffer. A load that is given
    /// up or fails is done again from its beginning, and its parts are told again.
    LoadWentOn {
        /// The component.
        component: ComponentId,
        /// The IN port that the data is for.
        port: Arc<str>,
        /// How many changes the part has.
        changes: u64,
        /// How long the index store of the component took to commit the part. None when it has
        /// none.
        commit: Option<Duration>,
    },
    /// The load has ended, in one way or another.
    LoadEnded {
        /// The component.
        component: ComponentId,
        /// How.
        outcome: LoadOutcome,
        /// How long it took, with every wait for a sender or a bootstrap provider.
        took: Duration,
    },
    /// B6, B7: the component begins again: its state is empty, and the numbers of its output
    /// begin at 0. When it loads starting data, [`Moment::LoadBegan`] follows. The first
    /// beginning of an object is not here.
    BeganAgain {
        /// The component.
        component: ComponentId,
    },
}

/// The changes of a record, or of several, by what they do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangeCounts {
    /// How many items are new.
    pub inserts: u64,
    /// How many items have other values.
    pub updates: u64,
    /// How many items are gone.
    pub deletes: u64,
}

impl ChangeCounts {
    /// How many changes there are.
    pub fn all(&self) -> u64 {
        self.inserts + self.updates + self.deletes
    }

    pub(crate) fn of(changes: &[Change]) -> Self {
        let mut counts = Self::default();
        for change in changes {
            match (change.is_insert(), change.is_delete()) {
                (true, _) => counts.inserts += 1,
                (_, true) => counts.deletes += 1,
                _ => counts.updates += 1,
            }
        }
        counts
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.inserts += other.inserts;
        self.updates += other.updates;
        self.deletes += other.deletes;
    }
}

/// An input of a component, for a component that is behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderOf {
    /// The reader.
    pub component: ComponentId,
    /// Its IN port.
    pub port: Arc<str>,
    /// The component that it reads.
    pub sender: ComponentId,
    /// The OUT port of the sender.
    pub sender_port: Arc<str>,
}

/// Why a push was refused. Each is one variant of [`PushError`], but for a record that does
/// not fit, which has two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// F3: the switch of the component is off.
    SwitchedOff,
    /// The component, or the `run` that this was made for, does not work any more.
    NotRunning,
    /// The component declares no such OUT port.
    NoSuchPort,
    /// C3: a transform of the OUT port refused a change.
    Transform,
    /// C3: the record does not have the form that the OUT port promises.
    Schema,
    /// B4: the position in the log of the outside system does not go on from the last one.
    WrongPosition,
    /// The push writes to a place in the state that is not the component's.
    NotStorable,
    /// C6: two records for one OUT port in one step.
    SecondPush,
    /// The state store did not take it, or the runner has a fault.
    Store,
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepOutcome {
    /// The graph has it: [`Moment::Processed`] came before.
    Done,
    /// It failed, and the component with it: [`Event::Failed`](crate::Event::Failed) comes.
    /// The same record comes again when the component runs again.
    Failed,
    /// It was dropped, with no failure of its own: the component was stopped, was paused or
    /// lost its place, or a sender began again. If the record is still there, it comes again.
    Undone,
}

/// How a load ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadOutcome {
    /// The component has all of its starting data. [`Event::Ready`](crate::Event::Ready) comes
    /// when it takes its place: at once, or when each of its senders has an object (G10).
    Done,
    /// A8: the component was stopped or paused, or a sender ceased. It loads again, from the
    /// beginning, when it can.
    GivenUp,
    /// The component failed during the load, for whatever reason: also when it lost its place
    /// (S3).
    Failed,
}

/// Tells the watcher. Its panic is not the one of the work that goes on here.
pub(crate) fn tell(watcher: &dyn Watcher, moment: Moment) {
    let _ = catch_unwind(AssertUnwindSafe(|| watcher.sees(moment)));
}

/// The refusal of a push on its way to the author, with what only the watcher hears.
pub(crate) struct Refused {
    pub(crate) error: PushError,
    reason: Refusal,
    /// An OUT port that the component declares.
    port: Option<Arc<str>>,
}

impl Refused {
    pub(crate) fn at(port: &str, reason: Refusal, error: PushError) -> Self {
        Self {
            error,
            reason,
            port: Some(port.into()),
        }
    }

    /// `only` is the port of the push, when it has one record. It is not asked for when nobody
    /// has compared it with the ports of the component.
    pub(crate) fn told(&self, component: ComponentId, only: Option<Arc<str>>) -> Moment {
        let port = match self.reason {
            Refusal::SwitchedOff | Refusal::Store => only,
            _ => self.port.clone(),
        };
        Moment::PushRefused {
            component,
            port,
            reason: self.reason,
        }
    }
}

impl From<PushError> for Refused {
    fn from(error: PushError) -> Self {
        let (reason, port) = match &error {
            PushError::SwitchedOff(_) => (Refusal::SwitchedOff, None),
            PushError::NotRunning => (Refusal::NotRunning, None),
            PushError::DoesNotFit { .. } => (Refusal::Schema, None),
            PushError::NoSuchPort { .. } => (Refusal::NoSuchPort, None),
            PushError::WrongPosition { port, .. } => (Refusal::WrongPosition, Some(port)),
            PushError::NotStorable { .. } => (Refusal::NotStorable, None),
            PushError::SecondPush { port } => (Refusal::SecondPush, Some(port)),
            PushError::Store(_) => (Refusal::Store, None),
        };
        let port = port.map(|port| port.as_str().into());
        Self {
            error,
            reason,
            port,
        }
    }
}

/// The port of a push that has one record.
pub(crate) fn only_port(records: &[(String, Changes)]) -> Option<Arc<str>> {
    match records {
        [(port, _)] => Some(port.as_str().into()),
        _ => None,
    }
}

/// A step that the watcher knows of. However it goes, the watcher hears of its end.
pub(crate) struct StepWatch(Box<Step>);

struct Step {
    shared: Arc<Shared>,
    component: ComponentId,
    port: Arc<str>,
    record: RecordId,
    notice: bool,
    began: Instant,
    commit: Option<Duration>,
    outcome: StepOutcome,
}

impl StepWatch {
    /// The step begins now. None without a watcher.
    pub(crate) fn begins(
        shared: &Arc<Shared>,
        component: &ComponentId,
        record: &Record,
    ) -> Option<Self> {
        if !shared.watches() {
            return None;
        }
        let step = Step {
            shared: shared.clone(),
            component: component.clone(),
            port: record.port().into(),
            record: record.id().clone(),
            notice: record.is_notice(),
            began: Instant::now(),
            commit: None,
            outcome: StepOutcome::Undone,
        };
        shared.tells(Moment::StepBegan {
            component: component.clone(),
            port: step.port.clone(),
            record: step.record.clone(),
            notice: step.notice,
            late: record.is_late(),
            changes: record.changes().len() as u64,
        });
        Some(Self(Box::new(step)))
    }

    /// The step ended like this. `Ok(false)` is one whose record the component had given back.
    pub(crate) fn ends<E>(step: Option<Self>, taken: &Result<bool, E>, commit: Option<Duration>) {
        if let Some(Self(mut step)) = step {
            step.commit = commit;
            step.outcome = match taken {
                Ok(true) => StepOutcome::Done,
                Ok(false) => StepOutcome::Undone,
                Err(_) => StepOutcome::Failed,
            };
        }
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let outcome = match std::thread::panicking() {
            true => StepOutcome::Failed,
            false => self.outcome,
        };
        self.shared.tells(Moment::StepEnded {
            component: self.component.clone(),
            port: self.port.clone(),
            record: self.record.clone(),
            notice: self.notice,
            outcome,
            took: self.began.elapsed(),
            commit: self.commit,
        });
    }
}
