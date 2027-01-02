// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the runner tells of the data while it moves: the [`Moment`]s of each component, and the
//! [`Watcher`] that says who hears them. A [`Follower`] goes with one piece of work from its begin
//! to its end, and a [`Trace`] goes with the records from one piece of work to the next.

use std::{
    any::Any,
    cell::Cell,
    future::{ready, Future},
    panic::{catch_unwind, resume_unwind, AssertUnwindSafe},
    pin::{pin, Pin},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadOutPort, ReadPorts, StepWrites},
    Change, Changes, ComponentId, Ports, PushError, Record, RecordId,
};
use futures_util::{
    future::{BoxFuture, Fuse},
    FutureExt,
};
use tokio::time::Instant;

use crate::{shared::drop_caught, world::Origin, ComponentPlan};

/// Says who hears what happens to the data of a graph
/// ([`Options::watcher`](crate::Options::watcher)), to count it and to time it.
///
/// It is asked about each component, and its answer hears what happens there
/// ([`ComponentWatcher`]). A [`Moment`] names no component, and it says a port by its place in
/// the list that [`Self::watches`] got. So a watcher that counts makes each counter when it is
/// asked, and looks up no name for a record.
///
/// Example: `orders` has the OUT ports `[out]`. The answer about it has one counter, for `out`
/// of `orders`, and adds to it at each [`Moment::Sent`] with the port 0.
pub trait Watcher: Send + Sync {
    /// The graph has this component now, or it has other ports now. The answer hears of it from
    /// here on, in the place of an earlier one. None: nobody wants to hear of it.
    ///
    /// **When.** In the call that gives the component its ports:
    /// [`Runner::add`](crate::Runner::add), [`Runner::replan`](crate::Runner::replan),
    /// [`Runner::built_with`](crate::Runner::built_with),
    /// [`Runner::gets_its_plan`](crate::Runner::gets_its_plan), and
    /// [`Runner::connect`](crate::Runner::connect) for an IN port that only the definition names
    /// (`Ports::inputs`). [`Runner::logged`](crate::Runner::logged) asks about each component
    /// that it begins with. The ports can be the same as before.
    ///
    /// **Where.** On the task that makes the call, before the graph takes it, and never under the
    /// lock of the graph. So it may ask the [`Runner`](crate::Runner) anything, and that still has
    /// the component as it was before the call. Nobody is asked for a call that has to wait for
    /// the store of a logged graph. When the graph refuses the call for another reason, the
    /// answer is dropped and has heard nothing.
    ///
    /// **A panic** of it ends in the runner. The component works, and nobody hears of it.
    fn watches(&self, component: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>>;

    /// This has happened, and it is about the graph and about no component. What
    /// [`ComponentWatcher`] says of the lock, the order and a panic is true here too.
    fn sees(&self, _moment: GraphMoment) {}
}

/// Hears what happens to the data of one component: the answer of [`Watcher::watches`].
///
/// **Where it is called.** On the task that did the work, after the lock of the graph is open.
/// So it may ask the [`Runner`](crate::Runner) anything, and what it asks is as new as the
/// moment or newer. Several tasks can call it at the same time. The work of that task waits
/// for it, so it must be quick and never block.
///
/// **The order.** The moments of one call come in the order in which they happened, also those
/// of several components. So do all moments of the work of one component: its
/// [`Moment::StepBegan`], what the step did, and its [`Moment::StepEnded`]. A source that pushes
/// from several tasks at once has the order of each task only. Some moments come on the task of
/// another component or of the controller, and have no order with the work of the component: what
/// another one did to it ([`Moment::PlaceLost`], [`Moment::Slow`], and a [`Moment::LoadEnded`]
/// that is not `Done`), and its beginnings ([`Moment::LoadBegan`] and [`Moment::BeganAgain`]). So
/// a [`Moment::LoadWentOn`] can be heard before the [`Moment::LoadBegan`] of its load.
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
/// ([`Refusal::NotRunning`]). Who heard of the work that began the task hears that.
pub trait ComponentWatcher: Send + Sync {
    /// This has happened.
    fn sees(&self, moment: Moment<'_>);

    /// Whether it wants [`Moment::Taken`]. When not, the runner makes none. It is asked once,
    /// right after [`Watcher::watches`].
    fn wants_takes(&self) -> bool {
        true
    }

    /// The same for [`Moment::StepBegan`]. Each [`Moment::StepEnded`] comes all the same.
    fn wants_beginnings(&self) -> bool {
        true
    }

    /// Whether the steps that come from a push of this component say how long ago the push was
    /// ([`Moment::StepEnded`]). Only who hears of the source is asked, and when it does not want
    /// that, no component after it says it. It is asked once too.
    fn wants_push_times(&self) -> bool {
        true
    }

    /// Whether it follows the work of the component ([`Self::follows`]). When not, the runner
    /// asks it about no work. It is asked once too.
    fn wants_to_follow(&self) -> bool {
        false
    }

    /// This work of the component begins, before the [`Moment`]s of it. The answer follows it
    /// until it has ended. None: nobody follows it, and what a step sends then carries the
    /// [`Trace`] of its record.
    ///
    /// Only for who [wants it](Self::wants_to_follow), and never for a step whose record is
    /// [`Trace::NotSampled`]. A push asks on the task of its author, in what the code of the
    /// author runs in.
    ///
    /// Example: `orders` pushes order 7, and the follower of the push says `Of(a)` for its
    /// trace. So `big-orders` and `audit` are asked about a step with `Of(a)`. The follower of
    /// the step of `big-orders` says `Of(b)`, and `email` is asked with `Of(b)`.
    fn follows(&self, _work: Begins<'_>) -> Option<Box<dyn Follower>> {
        None
    }
}

/// Work of a component that begins ([`ComponentWatcher::follows`]). A `port` is a place in a list
/// of [`Watched`], as in a [`Moment`].
#[derive(Debug, Clone, Copy)]
pub enum Begins<'a> {
    /// C6: a push of a source, from its call to its answer. In a logged graph the answer waits for
    /// the store (L3).
    Push {
        /// The OUT port, when the push has one record and the component has that port.
        port: Option<usize>,
        /// How many changes its records have, before the transforms of the OUT ports (C3).
        changes: u64,
    },
    /// C6: a step, with the transforms of the IN port and the commit of the index store.
    Step {
        /// The IN port of the record, or with `notice` the port for notices.
        port: usize,
        /// C10: the record is a notice of the component.
        notice: bool,
        /// C5: the component has processed a record with a later Source Time.
        late: bool,
        /// How many changes the record has, before the transforms of the IN port (C4).
        changes: u64,
        /// What the record carries. [`Trace::None`] for a notice, and for a record that an
        /// earlier process left in the log.
        trace: &'a Trace,
    },
    /// B2, B3: the component loads its starting data, all parts of it.
    Load,
}

/// What a record carries from the work that sent it to each step that it causes.
#[derive(Debug, Clone, Default)]
pub enum Trace {
    /// Nothing.
    #[default]
    None,
    /// The work was not sampled, and so nothing that comes from it is: the runner asks nobody
    /// about it, and hands this on.
    NotSampled,
    /// What a follower gave. The runner never looks into it.
    ///
    /// Give the ids of a span, and not the span: a record stays in its buffer after the last
    /// reader has processed it. It is dropped under the lock of the graph, so its drop must be
    /// quick, and must not ask the [`Runner`](crate::Runner). A panic of that drop ends there.
    Of(Arc<dyn Any + Send + Sync>),
}

/// Follows one piece of work of a component from its begin to its end: the answer of
/// [`ComponentWatcher::follows`].
///
/// The runner calls it and drops it without the lock of the graph. Whatever it does wrong ends in
/// the runner, and the work goes on as if nobody followed it.
pub trait Follower: Send + Sync {
    /// Gives this piece of the work something to run in, such as a span. The future that it
    /// returns polls the work, and drops it with itself.
    ///
    /// The code of the component is in it: for a step with the transforms of the IN port. The
    /// commit of a step is in another one. A push has no code of the component, so this is not
    /// called for it.
    fn scope<'a>(&self, work: BoxFuture<'a, ()>) -> BoxFuture<'a, ()> {
        work
    }

    /// What each record that this work sends carries. Only work that sends something is asked,
    /// once.
    fn trace(&self) -> Trace;

    /// The index store of the component begins to commit this step. The answer follows the
    /// commit, which ends before the step does. A step in a logged graph has none: the store gets
    /// it after its end (L1). A load has none either: [`Moment::LoadWentOn`] tells of the commit
    /// of each part.
    fn commits(&self) -> Option<Box<dyn Follower>> {
        None
    }

    /// The work has ended, after the [`Moment`]s of it. It comes once, also when the work was
    /// dropped or has panicked.
    fn ends(self: Box<Self>, how: Ended);
}

/// How work has ended that somebody followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    /// How. `Done` for a push is that the graph has it, and in a logged graph that the store has
    /// it (L3). `Undone` is a push that its author dropped before the answer, which the graph can
    /// have all the same, and a load that was given up (A8).
    pub outcome: StepOutcome,
    /// Why, when a push was refused. Its outcome is `Failed`.
    pub refused: Option<Refusal>,
    /// How many records it has sent: 0 when it is not `Done`.
    pub records: u64,
    /// How many changes these have. For a load, which sends nothing, it is how many it has loaded,
    /// however it ended.
    pub changes: u64,
}

/// A component and its ports, for [`Watcher::watches`]. A [`Moment`] says a port by its place in
/// one of these lists, and the lists stay as they are until the watcher is asked again.
#[derive(Debug, Clone, Copy)]
pub struct Watched<'a> {
    /// The component, by its lasting id.
    pub component: &'a ComponentId,
    /// Its IN ports: those that it names itself, and then those that only the definition names.
    pub in_ports: &'a [Arc<str>],
    /// Its OUT ports.
    pub out_ports: &'a [Arc<str>],
    /// Its ports for notices (C10). An IN port can have the same name.
    pub notice_ports: &'a [Arc<str>],
}

/// One thing that happened to the graph and to no component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphMoment {
    /// L1: the log of a logged graph has one more write, so one more step of the graph is safe.
    /// What waited for the write hears so after this. A memory graph has no such moment.
    Stored {
        /// L2: how many steps the log does not have yet.
        not_stored: usize,
        /// How long the log took, from the moment in which it got the write.
        took: Duration,
    },
}

/// One thing that happened to the data of a component. A `port` is a place in a list of
/// [`Watched`]. It carries no data, and it is made without an allocation. A push has no moment of
/// its own: each of its records has one, or its refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moment<'a> {
    /// F3, C3: a push was refused, and nothing of it is kept: one of a source, or one that a
    /// step made. The step can go on, and push again.
    ///
    /// The contract itself refuses some pushes before the graph hears of them, and those are
    /// not here: a second push to one port in one step, and a value that cannot be written.
    /// Nobody hears of a push through the side that
    /// [`Runner::graph_side`](crate::Runner::graph_side) gives: each is refused, because only a
    /// `run` can push.
    PushRefused {
        /// The name of the OUT port that it is about. It is always one that the component
        /// declares, so it can be a label. None when the refusal is about no single port, and for
        /// [`Refusal::NoSuchPort`].
        port: Option<&'a str>,
        /// Why.
        reason: Refusal,
    },
    /// C2: one record is in the buffer of an OUT port, once for all of its readers. This is
    /// the increase of [`OutPortNow::sent`](crate::OutPortNow::sent) by one. A push with no
    /// changes sends no record. A notice is not here ([`Moment::NoticeDue`]). In a logged graph
    /// a source hears of its push later, when the store has it (L3).
    Sent {
        /// The OUT port.
        port: usize,
        /// The changes, as every reader gets them.
        changes: ChangeCounts,
    },
    /// C5: the join of the component has taken a record from the buffer of a sender, and it now
    /// waits for its step. A component that gives back what it took takes it again, so this
    /// can come more than once for a record. Whether the record is late is not known yet: an
    /// earlier one can still be processed before it.
    ///
    /// Only for who [wants it](ComponentWatcher::wants_takes).
    Taken {
        /// The IN port, or with `notice` the port for notices.
        port: usize,
        /// C10: the record is a notice of the component.
        notice: bool,
    },
    /// A step begins: the component gets this record, unless the transforms of its IN port
    /// leave nothing of it (C4). Exactly one [`Moment::StepEnded`] follows, before another step
    /// of the component begins. A step that is tried again is another step. Starting data has no
    /// such moment ([`Moment::LoadWentOn`]).
    ///
    /// Only for who [wants it](ComponentWatcher::wants_beginnings).
    StepBegan {
        /// The IN port of the record, or with `notice` the port for notices.
        port: usize,
        /// The record. Its id names the sender, and the records that caused it (C9).
        record: &'a RecordId,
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
        /// The IN port of the record, or with `notice` the port for notices.
        port: usize,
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
    /// The step has ended, in one way or another. A component does one step at a time, so it is
    /// the one that began last. The time is from the look at the graph that gave the record to
    /// the look at which the graph takes the step. So the transforms of the IN port, a commit and
    /// every wait for the log of a logged graph are in it. The write of the state and the copy of
    /// what the step sends are not: they come after that look, under the lock of the graph. Another
    /// component that waits for the lock meanwhile, to get its record, has them in its own time.
    StepEnded {
        /// The port of [`Moment::StepBegan`].
        port: usize,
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
        /// How long ago the push was that this record comes from, and not one that the component
        /// has in its state (C6). The time is from the look at the graph that took the push to the
        /// one that takes the step. So in a logged graph every wait for the store between the two
        /// is in it.
        ///
        /// Only for a step that is [`StepOutcome::Done`]. None for a notice and for what comes from
        /// one, for what comes from a record that an earlier process left in the log, and when
        /// nobody [wants it](ComponentWatcher::wants_push_times).
        since_push: Option<Duration>,
    },
    /// C10: a notice that the component asked for is due, and it is on its way to it. The
    /// component then takes and processes it as a record with the mark `notice`. No other
    /// component hears of a notice, and it is no [`Moment::Sent`].
    NoticeDue {
        /// The port for notices.
        port: usize,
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
        /// The OUT port.
        port: usize,
        /// The most records that the buffer holds from now on.
        size: u64,
    },
    /// B2, B3: the component begins to load its starting data. Exactly one
    /// [`Moment::LoadEnded`] follows, and a [`Moment::LoadWentOn`] for each part.
    LoadBegan,
    /// B2: the component has processed a part of its starting data. This is no
    /// [`Moment::Processed`]: starting data has no place in a buffer. A load that is given
    /// up or fails is done again from its beginning, and its parts are told again.
    LoadWentOn {
        /// The IN port that the data is for.
        port: usize,
        /// How many changes the part has.
        changes: u64,
        /// How long the index store of the component took to commit the part. None when it has
        /// none.
        commit: Option<Duration>,
    },
    /// The load has ended, in one way or another.
    LoadEnded {
        /// How.
        outcome: LoadOutcome,
        /// How long it took, with every wait for a sender or a bootstrap provider.
        took: Duration,
    },
    /// B6, B7, G6: the component begins again: its state is empty, and the numbers of its output
    /// begin at 0. It lost its place and was started again, a sender of it began again, it gets
    /// an object that does not go on from the data, or the inputs or the OUT ports of one in a
    /// logged graph have changed while no process was there. When it loads starting data,
    /// [`Moment::LoadBegan`] follows, for a new object when it runs.
    ///
    /// It comes once for each beginning of a component, also when that loads more than once or
    /// gets more objects before it has begun, and a reader that begins again with its sender has
    /// its own. The first beginning of a component is not here, whatever objects it had before
    /// that. In a logged graph the component has begun before when the log has data of it, also
    /// in an earlier process.
    BeganAgain,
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
}

/// An input of a component that is behind, and who sends there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderOf {
    /// The IN port.
    pub port: usize,
    /// The component that it reads.
    pub sender: ComponentId,
    /// The name of the OUT port of the sender.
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

/// The names of the ports of a component, by the numbers that its moments have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortNames {
    pub(crate) component: ComponentId,
    pub(crate) ins: Vec<Arc<str>>,
    pub(crate) outs: Vec<Arc<str>>,
    pub(crate) notices: Vec<Arc<str>>,
}

impl PortNames {
    /// Those of a component that gets this plan. `given` are the IN ports of its inputs.
    pub(crate) fn of(plan: &ComponentPlan, given: impl IntoIterator<Item = Arc<str>>) -> Self {
        let names = |name: &String| name.as_str().into();
        let outs = plan.ports.out_ports().iter();
        Self {
            component: plan.id.clone(),
            ins: in_ports(&plan.ports, given),
            outs: outs.map(|port| port.name().into()).collect(),
            notices: plan.ports.notice_ports().iter().map(names).collect(),
        }
    }
}

/// The IN ports that a component names itself, and then the others of its inputs.
pub(crate) fn in_ports(ports: &Ports, given: impl IntoIterator<Item = Arc<str>>) -> Vec<Arc<str>> {
    let declared = ports.in_ports().iter();
    let mut all: Vec<Arc<str>> = declared.map(|port| port.name().into()).collect();
    for name in given {
        if !all.contains(&name) {
            all.push(name);
        }
    }
    all
}

/// What the watcher answered about a component with these ports.
pub(crate) struct Hears {
    pub(crate) ports: PortNames,
    /// It is code of the host. None: nobody hears of the component.
    watcher: Option<Arc<dyn ComponentWatcher>>,
    pub(crate) wants_takes: bool,
    wants_beginnings: bool,
    pub(crate) wants_push_times: bool,
    wants_to_follow: bool,
    /// When the clock of the graph began to count.
    clock_began: Instant,
}

impl Hears {
    /// Asks the watcher of the graph. The caller does not hold the lock.
    pub(crate) fn asks(watcher: &dyn Watcher, ports: PortNames, clock_began: Instant) -> Arc<Self> {
        let answer = catch_unwind(AssertUnwindSafe(|| {
            let watcher = watcher.watches(&Watched {
                component: &ports.component,
                in_ports: &ports.ins,
                out_ports: &ports.outs,
                notice_ports: &ports.notices,
            })?;
            let wants = (
                watcher.wants_takes(),
                watcher.wants_beginnings(),
                watcher.wants_push_times(),
                watcher.wants_to_follow(),
            );
            Some((watcher, wants))
        }));
        let (watcher, wants) = answer.ok().flatten().unzip();
        let (wants_takes, wants_beginnings, wants_push_times, wants_to_follow) =
            wants.unwrap_or_default();
        Arc::new(Self {
            ports,
            watcher,
            wants_takes,
            wants_beginnings,
            wants_push_times,
            wants_to_follow,
            clock_began,
        })
    }

    pub(crate) fn is_somebody(&self) -> bool {
        self.watcher.is_some()
    }

    /// The number of an IN port. None: the watcher was not asked about it.
    pub(crate) fn number_of(&self, in_port: &str) -> Option<usize> {
        self.ports.ins.iter().position(|name| **name == *in_port)
    }

    /// The name of an OUT port, when the component has it.
    pub(crate) fn out_port(&self, name: &str) -> Option<Arc<str>> {
        let mut outs = self.ports.outs.iter();
        outs.find(|out| ***out == *name).cloned()
    }

    /// The caller does not hold the lock. A panic is not the one of the work that goes on here.
    pub(crate) fn tell(&self, moment: Moment<'_>) {
        if let Some(watcher) = &self.watcher {
            let _ = catch_unwind(AssertUnwindSafe(|| watcher.sees(moment)));
        }
    }

    /// Who follows this work, which begins now. The caller does not hold the lock.
    pub(crate) fn follows(&self, work: Begins<'_>) -> Option<Followed> {
        let watcher = self.watcher.as_ref().filter(|_| self.wants_to_follow)?;
        Followed::of(|| watcher.follows(work))
    }

    /// The same for a push of these.
    pub(crate) fn follows_a_push(&self, writes: &StepWrites) -> Option<Followed> {
        if !self.wants_to_follow {
            return None;
        }
        let port = match &writes.records[..] {
            [(name, _)] => self.ports.outs.iter().position(|out| **out == **name),
            _ => None,
        };
        let changes = writes
            .records
            .iter()
            .map(|(_, changes)| changes.len() as u64);
        let changes = changes.sum();
        self.follows(Begins::Push { port, changes })
    }
}

impl Drop for Hears {
    fn drop(&mut self) {
        drop_caught(self.watcher.take());
    }
}

/// What has happened under the lock, and is told when the lock is open.
pub(crate) enum Told {
    /// None: it is of the same component as the one before it. So a push or a step with many
    /// records counts one reference.
    OfAComponent(Option<Arc<Hears>>, Moment<'static>),
    OfTheGraph(GraphMoment),
}

/// Tells all of it. `watcher` is the one of the graph. The caller does not hold the lock.
pub(crate) fn tells_all(mut told: Vec<Told>, watcher: &dyn Watcher) {
    let mut hears = None;
    for told in told.drain(..) {
        match told {
            Told::OfAComponent(who, moment) => {
                hears = who.or(hears);
                if let Some(hears) = &hears {
                    hears.tell(moment);
                }
            }
            Told::OfTheGraph(moment) => {
                let _ = catch_unwind(AssertUnwindSafe(|| watcher.sees(moment)));
            }
        }
    }
    keeps_the_list(told);
}

thread_local! {
    /// A list that was told and is empty. The next world that has something to tell on this
    /// thread gets it for its full one, so that no moment allocates.
    static EMPTY: Cell<Vec<Told>> = const { Cell::new(Vec::new()) };
}

/// A list that was longer is not kept: it was for a change of the whole graph.
const LONGEST_KEPT: usize = 1_000;

/// An empty list, for a full one.
pub(crate) fn empty_list() -> Vec<Told> {
    EMPTY.try_with(Cell::take).unwrap_or_default()
}

/// This list was told, and is empty.
fn keeps_the_list(told: Vec<Told>) {
    if told.capacity() <= LONGEST_KEPT {
        // On a thread that ends there is no next world.
        let _ = EMPTY.try_with(|empty| empty.set(told));
    }
}

/// The refusal of a push on its way to the author, with what only the watcher hears.
#[derive(Debug)]
pub(crate) struct Refused {
    pub(crate) error: PushError,
    pub(crate) reason: Refusal,
    /// An OUT port that the component declares. The error can name it too.
    port: Option<Arc<str>>,
}

impl Refused {
    pub(crate) fn at(port: Option<Arc<str>>, reason: Refusal, error: PushError) -> Self {
        Self {
            error,
            reason,
            port,
        }
    }

    /// `only` is the port of the push, when it has one record and the component has that port.
    pub(crate) fn of_a_push(error: PushError, only: Option<Arc<str>>) -> Self {
        let refused = Self::from(error);
        let is_about_all = matches!(
            refused.reason,
            Refusal::SwitchedOff | Refusal::NotRunning | Refusal::Store
        );
        Self {
            port: only.filter(|_| is_about_all),
            ..refused
        }
    }

    pub(crate) fn told(&self) -> Moment<'_> {
        let port = match &self.error {
            PushError::WrongPosition { port, .. } | PushError::SecondPush { port } => {
                Some(port.as_str())
            }
            _ => self.port.as_deref(),
        };
        let reason = self.reason;
        Moment::PushRefused { port, reason }
    }
}

/// A refusal that is about no port, or whose error names it.
impl From<PushError> for Refused {
    fn from(error: PushError) -> Self {
        let reason = match &error {
            PushError::SwitchedOff(_) => Refusal::SwitchedOff,
            PushError::NotRunning => Refusal::NotRunning,
            PushError::DoesNotFit { .. } => Refusal::Schema,
            PushError::NoSuchPort { .. } => Refusal::NoSuchPort,
            PushError::WrongPosition { .. } => Refusal::WrongPosition,
            PushError::NotStorable { .. } => Refusal::NotStorable,
            PushError::SecondPush { .. } => Refusal::SecondPush,
            PushError::Store(_) => Refusal::Store,
        };
        Self::at(None, reason, error)
    }
}

/// How many records these are, and how many changes they have. A port with no changes gets no
/// record.
fn sent(records: &[(String, Changes)]) -> (u64, u64) {
    let records = records.iter().map(|(_, changes)| changes.len() as u64);
    let records = records.filter(|changes| *changes > 0);
    records.fold((0, 0), |(records, all), changes| {
        (records + 1, all + changes)
    })
}

/// Work that somebody follows. However it goes, its end is told, once: when this is dropped.
pub(crate) struct Followed {
    /// It is code of the host. None: it has been told the end.
    follower: Option<Box<dyn Follower>>,
    how: Ended,
    /// How many changes a load has loaded.
    loaded: AtomicU64,
}

impl Followed {
    fn of(asks: impl FnOnce() -> Option<Box<dyn Follower>>) -> Option<Self> {
        let follower = catch_unwind(AssertUnwindSafe(asks)).ok().flatten()?;
        Some(Self {
            follower: Some(follower),
            how: Ended {
                outcome: StepOutcome::Undone,
                refused: None,
                records: 0,
                changes: 0,
            },
            loaded: AtomicU64::new(0),
        })
    }

    fn trace(&self) -> Trace {
        let trace = || self.follower.as_ref().map(|follower| follower.trace());
        let trace = catch_unwind(AssertUnwindSafe(trace));
        trace.ok().flatten().unwrap_or_default()
    }

    /// C6: a push is checked, and this is what it gives the graph. Returns what its records carry,
    /// without the time at which the graph takes them.
    pub(crate) fn pushes(push: &mut Option<Self>, writes: &StepWrites) -> Origin {
        let trace = push.as_mut().map(|push| {
            (push.how.records, push.how.changes) = sent(&writes.records);
            match push.how.records {
                0 => Trace::None,
                _ => push.trace(),
            }
        });
        Origin {
            accepted: None,
            trace: trace.unwrap_or_default(),
        }
    }

    /// The push has its answer.
    pub(crate) fn push_ends(mut push: Option<Self>, refused: Option<Refusal>) {
        if let Some(push) = &mut push {
            push.how.refused = refused;
            push.ended(match refused {
                Some(_) => StepOutcome::Failed,
                None => StepOutcome::Done,
            });
        }
    }

    pub(crate) fn ended(&mut self, outcome: StepOutcome) {
        self.how.outcome = outcome;
    }

    /// B2: a part with so many changes is loaded.
    pub(crate) fn loaded(&self, changes: usize) {
        self.loaded.fetch_add(changes as u64, SeqCst);
    }

    /// The commit of this step, in the scope of the step and in the one of who follows the
    /// commit.
    async fn commit<T, E>(
        &self,
        commit: impl Future<Output = (T, Result<(), E>)> + Send,
    ) -> (T, Result<(), E>)
    where
        T: Send,
        E: Send,
    {
        let commits = || self.follower.as_ref().and_then(|step| step.commits());
        let Some(mut followed) = Self::of(commits) else {
            return self.scope(commit).await;
        };
        let (kept, committed) = self.scope(followed.scope(commit)).await;
        followed.ended(match committed {
            Ok(()) => StepOutcome::Done,
            Err(_) => StepOutcome::Failed,
        });
        (kept, committed)
    }

    /// Does this work in the scope that the follower gives.
    ///
    /// The scope only borrows the work. So a panic of the scope, and an end of it before the one
    /// of the work, lose nothing: the work goes on without the scope. A panic of the work itself
    /// goes on from here, as it does without a scope. When this is dropped, the work is dropped in
    /// the scope.
    pub(crate) async fn scope<F>(&self, work: F) -> F::Output
    where
        F: Future + Send,
        F::Output: Send,
    {
        let mut work = pin!(AssertUnwindSafe(work).catch_unwind().fuse());
        let mut ended = None;
        let drops_the_work = AtomicBool::new(false);
        let lent = Lent {
            work: work.as_mut(),
            ended: &mut ended,
            drops_the_work: &drops_the_work,
        };
        let scope = || self.follower.as_ref().map(|it| it.scope(Box::pin(lent)));
        if let Ok(Some(scope)) = catch_unwind(AssertUnwindSafe(scope)) {
            let mut scope = Scope {
                scope,
                drops_the_work: Some(&drops_the_work),
            };
            let _ = AssertUnwindSafe(&mut scope.scope).catch_unwind().await;
            scope.drops_the_work = None;
            drop_caught(scope);
        }
        let ended = match ended {
            Some(ended) => ended,
            None => work.await,
        };
        ended.unwrap_or_else(|panic| resume_unwind(panic))
    }
}

impl Drop for Followed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.how.outcome = StepOutcome::Failed;
        }
        if self.how.outcome != StepOutcome::Done {
            (self.how.records, self.how.changes) = (0, 0);
        }
        self.how.changes += self.loaded.load(SeqCst);
        if let Some(follower) = self.follower.take() {
            let how = self.how;
            let _ = catch_unwind(AssertUnwindSafe(|| follower.ends(how)));
        }
    }
}

/// The work as its scope has it.
struct Lent<'a, F: Future> {
    work: Pin<&'a mut Fuse<F>>,
    ended: &'a mut Option<F::Output>,
    drops_the_work: &'a AtomicBool,
}

impl<F: Future> Future for Lent<'_, F> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if self.ended.is_none() {
            match self.work.as_mut().poll(context) {
                Poll::Ready(ended) => *self.ended = Some(ended),
                Poll::Pending => return Poll::Pending,
            }
        }
        Poll::Ready(())
    }
}

impl<F: Future> Drop for Lent<'_, F> {
    fn drop(&mut self) {
        if self.drops_the_work.load(SeqCst) {
            self.work.set(Fuse::terminated());
            self.drops_the_work.store(false, SeqCst);
        }
    }
}

/// The scope of a piece of work that goes on. When it is dropped here, the work goes with it.
struct Scope<'a> {
    scope: BoxFuture<'a, ()>,
    drops_the_work: Option<&'a AtomicBool>,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let Some(drops_the_work) = self.drops_the_work else {
            return;
        };
        drops_the_work.store(true, SeqCst);
        let scope = std::mem::replace(&mut self.scope, Box::pin(ready(())));
        if let Err(panic) = catch_unwind(AssertUnwindSafe(|| drop(scope))) {
            // The drop of the work has not ended, so this is a panic of the component.
            if drops_the_work.load(SeqCst) {
                resume_unwind(panic);
            }
        }
    }
}

/// A step of a component that somebody hears of. However it goes, its end is told.
pub(crate) struct StepWatch {
    hears: Arc<Hears>,
    port: usize,
    notice: bool,
    /// Each time is how long the clock of the graph had counted, in nanoseconds.
    began: u64,
    /// None: the graph was not looked at for it, so the clock is read for the end.
    ended: Option<u64>,
    /// The one of the record.
    origin: Option<Arc<Origin>>,
    commit: Option<Duration>,
    outcome: StepOutcome,
    /// How many records it sends when it is done, and how many changes they have. It is counted
    /// for who follows the step.
    sends: (u64, u64),
    /// It hears the end after this has told it.
    followed: Option<Followed>,
}

impl StepWatch {
    /// The component got this record at `began`, through the port with this number, and its step
    /// begins now. `origin` is the one of the record.
    pub(crate) fn begins(
        hears: &Arc<Hears>,
        (port, (began, origin)): (usize, (u64, Option<Arc<Origin>>)),
        record: &Record,
    ) -> Self {
        let (notice, late) = (record.is_notice(), record.is_late());
        let changes = record.changes().len() as u64;
        let trace = origin.as_ref().map_or(&Trace::None, |origin| &origin.trace);
        let followed = match trace {
            Trace::NotSampled => None,
            Trace::None | Trace::Of(_) => hears.follows(Begins::Step {
                port,
                notice,
                late,
                changes,
                trace,
            }),
        };
        let step = Self {
            hears: hears.clone(),
            port,
            notice,
            began,
            ended: None,
            origin,
            commit: None,
            outcome: StepOutcome::Undone,
            sends: (0, 0),
            followed,
        };
        if hears.wants_beginnings {
            hears.tell(Moment::StepBegan {
                port,
                record: record.id(),
                notice,
                late,
                changes,
            });
        }
        step
    }

    pub(crate) fn followed(&self) -> Option<&Followed> {
        self.followed.as_ref()
    }

    /// The component has made these in its step. Returns what the records carry. None: what the
    /// one of the step carries.
    pub(crate) fn sends(watch: &mut Option<Self>, writes: &StepWrites) -> Option<Arc<Origin>> {
        let step = watch.as_mut()?;
        let followed = step.followed.as_ref()?;
        step.sends = sent(&writes.records);
        let accepted = step.origin.as_ref().and_then(|origin| origin.accepted);
        (step.sends.0 > 0).then(|| {
            let trace = followed.trace();
            Arc::new(Origin { accepted, trace })
        })
    }

    /// The commit of the step, for who follows it.
    pub(crate) async fn commit<T, E>(
        watch: Option<&Self>,
        commit: impl Future<Output = (T, Result<(), E>)> + Send,
    ) -> (T, Result<(), E>)
    where
        T: Send,
        E: Send,
    {
        match watch.and_then(Self::followed) {
            Some(followed) => Box::pin(followed.commit(commit)).await,
            None => commit.await,
        }
    }

    /// The step ended like this, `at` this time of the clock. `Ok(false)` is one whose record the
    /// component had given back.
    #[inline]
    pub(crate) fn ends<E>(
        watch: &mut Option<Self>,
        at: Option<u64>,
        taken: &Result<bool, E>,
        commit: Option<Duration>,
    ) {
        if let Some(step) = watch {
            (step.ended, step.commit) = (at, commit);
            step.outcome = match taken {
                Ok(true) => StepOutcome::Done,
                Ok(false) => StepOutcome::Undone,
                Err(_) => StepOutcome::Failed,
            };
            *watch = None;
        }
    }
}

impl Drop for StepWatch {
    fn drop(&mut self) {
        let outcome = match std::thread::panicking() {
            true => StepOutcome::Failed,
            false => self.outcome,
        };
        let ended = self.ended.unwrap_or_else(|| {
            let counted = self.hears.clock_began.elapsed().as_nanos();
            u64::try_from(counted).unwrap_or(u64::MAX)
        });
        let since = |time: u64| Duration::from_nanos(ended.saturating_sub(time));
        let accepted = self.origin.as_ref().and_then(|origin| origin.accepted);
        let accepted = accepted.filter(|_| outcome == StepOutcome::Done);
        if let Some(followed) = &mut self.followed {
            followed.ended(outcome);
            (followed.how.records, followed.how.changes) = self.sends;
        }
        self.hears.tell(Moment::StepEnded {
            port: self.port,
            notice: self.notice,
            outcome,
            took: since(self.began),
            commit: self.commit,
            since_push: accepted.map(since),
        });
    }
}
