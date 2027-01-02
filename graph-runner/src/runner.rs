// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeMap,
    fmt,
    future::Future,
    sync::{Arc, Mutex},
};

use drasi_contracts::{
    contract::{
        graph_side::GraphSide, Activity, ComponentId, ComponentObject, GraphTime, Reader, StopMode,
    },
    sync::MutexExt,
};
use drasi_graph_flow::{Command, ComponentId as Place, Doing, Lifecycle, Switch};
use futures_util::{future::BoxFuture, FutureExt};
use serde_json::Value;
use tokio::{
    runtime::Handle,
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
    task::AbortHandle,
};

use crate::{
    beginning,
    line::line,
    session::Piece,
    shared::{Clock, Locked, Shared},
    side::Side,
    turns::AtTheLine,
    watch::{Hears, PortNames},
    work::work,
    world::World,
    BuiltObject, ComponentPlan, Event, Exchanged, GivesBack, Input, LaterIndex, LineNow,
    LogOptions, NotBuilt, NotStarted, ObjectNumber, Observed, Prepared, RunnerError, Start,
    Watcher, WholeGraph,
};

/// A clock that says the time of the outside world (C8).
pub type GraphClock = Arc<dyn Fn() -> GraphTime + Send + Sync>;

/// Puts work of this component in the scope that the host has for it, such as the one of
/// its logs: `|id, work| Box::pin(SCOPE.scope(id.clone(), work))`.
///
/// The future that it returns must do the work to its end and drop it with itself. The
/// function must not panic.
pub type TaskScope =
    Arc<dyn Fn(&ComponentId, BoxFuture<'static, ()>) -> BoxFuture<'static, ()> + Send + Sync>;

/// Who asks that a component runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartedBy {
    /// A start request of a person. Only this ends the error of a component that
    /// lost its place (G9).
    Person,
    /// The graph itself: a retry after a failure, or a resume after a pause.
    Graph,
}

/// What a runner can be given.
#[derive(Default)]
pub struct Options {
    /// Gets every action that the runner takes on the flow, in order. Without
    /// it nothing is collected.
    pub observer: Option<UnboundedSender<Observed>>,
    /// The Graph Time at the beginning. Without it, the time of the system. A logged graph
    /// begins at the time that its log has, when that is later (C8).
    pub graph_time: Option<GraphTime>,
    /// The Graph Time follows this clock forward, and never back: it is the latest time that
    /// the clock has said, and stands still while the clock does. Without it, it
    /// follows the clock of the system, or, when `graph_time` is given, no clock
    /// but the one of the runtime.
    ///
    /// The ids of the records of a memory graph begin at the time that it says when the runner is
    /// made (C9), and those of a logged one at the time of its first beginning. So
    /// a clock that says the same time in the next process gives the same ids again.
    pub clock: Option<GraphClock>,
    /// Gets all work that runs code of a component, before the work begins: the task of
    /// the component, a call to its index store that goes on in a task of its own, and
    /// the stream of its present state, which its reader reads. [`Runner::runs`] calls it
    /// for the first, on the thread of the caller; it is called for the others inside the
    /// scope that it gave the first. Without it, the work runs as it is.
    pub task_scope: Option<TaskScope>,
    /// Says who hears what happens to the data of each component, to count it and to time it:
    /// see [`Watcher`]. Without it nothing is collected, and the runner reads no clock for it.
    pub watcher: Option<Arc<dyn Watcher>>,
}

impl fmt::Debug for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("observer", &self.observer)
            .field("graph_time", &self.graph_time)
            .field("clock", &self.clock.is_some())
            .field("task_scope", &self.task_scope.is_some())
            .field("watcher", &self.watcher.is_some())
            .finish()
    }
}

/// The flow of one component, for a host that looks at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentFlow {
    /// G3: the switch as the user set it.
    pub switched_on: bool,
    /// G1: its effect now.
    pub switch: Switch,
    /// S7: what the component is doing.
    pub doing: Doing,
    /// C5: the records that came late.
    pub late: u64,
    /// C6: what the index store of the component has not answered. The object does not
    /// come back before it has.
    pub waits_for_store: Option<StoreCall>,
    /// What was accepted during a commit and is done after it, in this order. The fields
    /// above are as they were until then. A logged graph puts nothing off.
    pub put_off: Vec<PutOffCall>,
    /// G7, G10: the senders without an object that the component waits for before it takes its
    /// place on its inputs. The wait is no error, and ends by itself when the last of them is
    /// built. Empty for a component that has its place, and for one that loads from its inputs.
    /// A component that is not Running or whose switch is off has them here too, and does not
    /// wait for them alone.
    pub senders_without_an_object: Vec<ComponentId>,
}

/// S7: the ports of one component at one moment, for a host that looks at it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComponentPorts {
    /// Its connected IN ports. One for notices (C10) is not here.
    pub inputs: Vec<InPortNow>,
    /// Its OUT ports, in the order in which it declares them.
    pub outputs: Vec<OutPortNow>,
}

/// An IN port with a sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPortNow {
    /// The connection.
    pub input: Input,
    /// How many records of the OUT port the component has processed, or has in its starting
    /// data. None when it has no place at the port: it has not begun, or it has lost its
    /// place (S3).
    pub position: Option<u64>,
}

/// An OUT port with its buffer and its readers.
#[derive(Debug, Clone, PartialEq)]
pub struct OutPortNow {
    /// Its name.
    pub name: String,
    /// How many records were pushed to it since the component began its output (A6).
    pub sent: u64,
    /// How many records its buffer holds. One that every reader has processed is not there
    /// any more (C2).
    pub held: usize,
    /// The most records that its buffer holds (S8).
    pub size: usize,
    /// Where each reader is, and what it does.
    pub readers: Vec<Reader>,
}

/// The numbers of one component that change all the time, at one moment, for a host that reads
/// them often ([`Runner::gauges_of`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentGauges {
    /// S7: what the component does.
    pub activity: Activity,
    /// The buffers of its OUT ports, in the order of
    /// [`Watched::out_ports`](crate::Watched::out_ports).
    pub outputs: Vec<BufferGauges>,
}

/// The buffer of an OUT port, and who reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferGauges {
    /// The name of the port.
    pub port: Arc<str>,
    /// How many records it holds.
    pub held: usize,
    /// The most records that it holds (S8).
    pub size: usize,
    /// Each reader of the port.
    pub readers: Vec<ReaderGauge>,
}

/// How far a reader of an OUT port is behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderGauge {
    /// The component that reads.
    pub reader: ComponentId,
    /// Its IN port.
    pub in_port: Arc<str>,
    /// How many records of the port it has still to process. 0 when it has no place there.
    pub behind: usize,
}

/// A call to an index store that nothing cuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreCall {
    /// The session of a step begins.
    Begin,
    /// The session of a step is committed. In a logged graph: the session belongs to a write
    /// that the log has not applied.
    Commit,
}

/// What waits for the end of a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutOffCall {
    /// [`Runner::stops`].
    Stops(StopMode),
    /// [`Runner::pauses`].
    Pauses,
    /// [`Runner::command`].
    Command(Command),
    /// The work beside the step has failed: [`Event::Failed`] comes.
    Failure,
}

/// Runs the work of the components of one graph.
///
/// The controller calls it whenever something about a component changed, and
/// reads its [`Event`]s. The calls and their order are in the
/// [documentation of the crate](crate). No call waits: in a logged graph
/// [`Self::with_room`] does it for each of them. The runner changes the state of
/// a component by itself in one case: a failure stops it ([`Event::Failed`]).
///
/// [`Self::close`] ends it, and says when nothing more is written to a store. When it is
/// only dropped, the work of every component is dropped too, no object comes back, and a
/// commit that has begun goes on, as does the write that the log of a logged graph has.
pub struct Runner {
    shared: Arc<Shared>,
    runtime: Handle,
    /// The last task of each component. The map is whole after a panic.
    tasks: Mutex<BTreeMap<ComponentId, AbortHandle>>,
}

impl Runner {
    /// A memory graph with no component (M1). The work runs on `runtime`, which can have one
    /// thread. [`Self::logged`] makes the runner of a logged graph.
    ///
    /// # Errors
    ///
    /// Returns the error of the flow.
    pub fn new(
        runtime: Handle,
        options: Options,
    ) -> Result<(Self, UnboundedReceiver<Event>), RunnerError> {
        let (sender, events) = unbounded_channel();
        let clock = Clock::new(options.graph_time, options.clock, GraphTime::default());
        let world = World::new(sender, options.observer, clock.now())?;
        let shared = Shared::new(world, clock, options.task_scope, options.watcher);
        Ok((Self::over(runtime, shared), events))
    }

    /// A logged graph (M1): each of its steps goes to this log, in one line and in the order in
    /// which the steps happened (L1). It is the graph that the log has, with the definition of
    /// now (L4, LG5), and an empty log has none yet.
    ///
    /// Every component of `graph` that has a plan is there when this returns, with its data and
    /// without an object. So the controller builds each of them, with [`Self::built`] and `true`, and it
    /// goes on where the log has it (LG4), or with `false` when its data is not of the definition of
    /// now ([`Self::record_of`]). The ids of the records go on too (A16), and the
    /// Graph Time is never earlier than the one that the log has (C8). It is as if the process
    /// had not ended, but for this:
    ///
    /// - A component whose inputs or whose OUT ports are not those that the log has of it begins
    ///   again, and so do its readers (G6). It has no data then.
    /// - What the log has and `graph` lacks is erased, with its indexes (LG3).
    /// - A component that the log lacks begins, with the switch of its plan.
    /// - A buffer gets the size of the plan, when its component goes on (S8).
    ///
    /// A component of [`WholeGraph::without_a_plan`] that the log has is there too, as a place
    /// holder: for the flow, for the store and for every other component it is a component of the
    /// plan that is at rest and has no object. It can get no object until
    /// [`Self::gets_its_plan`] gives its plan. [`Self::inputs_not_connected`] says which inputs
    /// wait for that.
    ///
    /// The first write says all this at once. Until the log has it, every call has to wait
    /// ([`Self::with_room`]).
    ///
    /// Dropping the future is safe: it only reads.
    ///
    /// # Errors
    ///
    /// Refuses what [`Self::add`] and [`Self::connect`] refuse, a component that is there with a
    /// plan and without one ([`RunnerError::WithAndWithoutAPlan`]), and a log that cannot be read
    /// ([`RunnerError::LogNotRead`]). Nothing was written then.
    pub async fn logged(
        runtime: Handle,
        options: Options,
        log: LogOptions,
        graph: WholeGraph,
    ) -> Result<(Self, UnboundedReceiver<Event>), RunnerError> {
        let (sender, events) = unbounded_channel();
        let found = beginning::read(&*log.log, graph.ids()).await?;
        let mut world = World::planned(sender, &log, graph, &found.graph)?;
        let (reached, writes) = (found.graph.graph_time(), found.writes);
        let clock = Clock::new(options.graph_time, options.clock, reached);
        let (behind, now, observer) = (log.steps_behind, clock.now(), options.observer);
        let form = world.begins_from(found, behind, now, observer)?;
        let shared = Shared::new(world, clock, options.task_scope, options.watcher);
        let runner = Self::over(runtime, shared);
        let line = line(runner.shared.clone(), log.log, writes, form);
        let piece = runner.shared.pieces.one();
        runner.runtime.spawn(whole(line, piece));
        Ok((runner, events))
    }

    fn over(runtime: Handle, shared: Shared) -> Self {
        Self {
            shared: Arc::new(shared),
            runtime,
            tasks: Mutex::default(),
        }
    }

    fn at<T>(
        &self,
        id: &ComponentId,
        action: impl FnOnce(&mut World, Place) -> Result<T, RunnerError>,
    ) -> Result<T, RunnerError> {
        let mut world = self.world()?;
        let at = world.place(id)?;
        action(&mut world, at)
    }

    fn world(&self) -> Result<Locked<'_>, RunnerError> {
        let world = self.shared.world()?;
        world.require_a_store()?;
        match world.is_closed() {
            true => Err(RunnerError::Closed),
            false => Ok(world),
        }
    }

    /// Makes a call that can give a component other ports. A watcher of the graph is asked first
    /// who hears of the component. It is code of the host, so no lock is held then. `ports` are
    /// those that the component will have. None: they stay as they are, or the call is refused,
    /// which it says itself.
    fn with_its_watcher<G, T>(
        &self,
        given: G,
        ports: impl Fn(&World, &G) -> Option<PortNames>,
        call: impl FnOnce(&mut World, G, Option<Arc<Hears>>) -> Result<T, RunnerError>,
    ) -> Result<T, RunnerError> {
        let mut asked: Option<Arc<Hears>> = None;
        loop {
            let mut world = self.world()?;
            let ports = match self.shared.watches() {
                true => ports(&world, &given),
                false => None,
            };
            if ports.as_ref() == asked.as_ref().map(|asked| &asked.ports) {
                // The last of it is never dropped under the lock.
                let done = call(&mut world, given, asked.clone());
                drop(world);
                return done;
            }
            // Nobody was asked yet, or another call has changed the graph since.
            drop(world);
            asked = ports.and_then(|ports| self.shared.asks(ports));
        }
    }

    // ---- The store of a logged graph

    /// Makes a call, and makes it again for as long as it has to wait for the store of a logged
    /// graph (L2). In a memory graph this is the call and nothing more.
    ///
    /// The calls of the runner do not wait. One that puts something on the line of writes is
    /// refused with [`RunnerError::WaitsForTheStore`] while the store is as far behind as it may
    /// be. It has changed nothing then. This is the one place where a controller waits, and it gets
    /// its turn in the order in which it came: also when another caller took the room first, the
    /// call is only made once more.
    ///
    /// `given` is what the call takes and its refusal gives back: the object of
    /// [`Self::built`] and [`Self::runs`], and `()` for each other call.
    ///
    /// ```ignore
    /// runner.with_room((), |runner, ()| runner.stops(&id, StopMode::Drain)).await?;
    /// let object = runner.with_room(object, |runner, it| runner.built(&id, it, false, None)).await?;
    /// ```
    ///
    /// Dropping it is safe: either the call was made, or nothing has happened.
    ///
    /// # Errors
    ///
    /// Returns what the call returns, but never that it has to wait.
    pub async fn with_room<G, T, E: GivesBack<G>>(
        &self,
        given: G,
        mut call: impl FnMut(&Self, G) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut given = given;
        let (mut at_the_line, turn) = (AtTheLine::new(&self.shared), Arc::default());
        loop {
            given = match call(self, given).map_err(GivesBack::given_back) {
                Ok(done) => return Ok(done),
                Err(Err(error)) => return Err(error),
                Err(Ok(given)) => given,
            };
            // The call itself says what is wrong, and gives back what it was given.
            self.shared
                .has_a_place(&mut at_the_line.number, &turn)
                .await;
        }
    }

    /// L2: how far the store is behind, and who waits for it. None in a memory graph.
    ///
    /// # Errors
    ///
    /// Refuses a runner that is closed or whose store has failed.
    pub fn line(&self) -> Result<Option<LineNow>, RunnerError> {
        Ok(self.world()?.line_now())
    }

    /// L4: an error when the store of a logged graph has failed, also when the runner is closed since.
    /// It costs only the lock of the graph.
    ///
    /// # Errors
    ///
    /// Returns what every call gets then ([`RunnerError::StoreFailed`]).
    pub fn has_its_store(&self) -> Result<(), RunnerError> {
        self.shared.world()?.require_a_store()
    }

    /// L4: waits until the store of a logged graph has failed. The graph has ended then, and this
    /// returns what every call gets from there on ([`RunnerError::StoreFailed`]). When the runner is
    /// closed before that it returns [`RunnerError::Closed`]. A memory graph has no such store, so
    /// there it never returns.
    ///
    /// Nothing wakes it before, so it costs nothing while the graph works. It can be dropped at its
    /// await.
    pub async fn store_has_failed(&self) -> RunnerError {
        let over = self.shared.world_at_the_end().hears_the_end();
        let Some(mut over) = over else {
            return std::future::pending().await;
        };
        // The sender is in the world, so there is no error.
        let _ = over.wait_for(|over| *over).await;
        match self.line() {
            Err(error) => error,
            Ok(_) => RunnerError::Closed,
        }
    }

    // ---- The graph

    /// The component is in the graph. It has no object and no input yet.
    ///
    /// # Errors
    ///
    /// Refuses a component that is there, a size for a port that is not there, and a plan
    /// without the index store or the archive that the ports need (K4).
    pub fn add(&self, plan: ComponentPlan) -> Result<(), RunnerError> {
        self.with_its_watcher(plan, World::ports_to_add, World::add)
    }

    /// The plan of a place holder of a logged graph ([`WholeGraph::without_a_plan`]) has come.
    /// It is a component of the plan from now on, and the result is the same as if
    /// [`Self::logged`] had had this plan. [`Self::add`] is for a component that is not in the
    /// graph: the log had nothing of it.
    ///
    /// - With the OUT ports and the ports for notices that the log has, the component goes on:
    ///   [`Self::built`] with `true`. A buffer gets the size of the plan (S8), and the switch is
    ///   as the plan says (LG5), but not that of a component that has left the graph.
    /// - With other ones, or with another role, it is erased and begins again (G6, LG3), and so
    ///   does each of its readers that has run. Each of these must be at rest, and keeps its
    ///   object. This is one call: nothing else happens between its writes.
    ///
    /// [`Self::connect`] then makes the inputs that waited ([`Self::inputs_not_connected`]). A
    /// component that has run and gets one more input is erased first, with [`Self::leaves`].
    ///
    /// # Errors
    ///
    /// Refuses a component that has a plan ([`RunnerError::HasAPlan`]); what [`Self::add`]
    /// refuses in a plan; another way to start or another window than the graph began with
    /// ([`RunnerError::OtherDefinition`]); a plan without a port that a connection has
    /// ([`RunnerError::NoSuchPort`]); and, when the component begins again, a reader that has run
    /// and is not at rest ([`RunnerError::ReaderHasRun`]).
    pub fn gets_its_plan(&self, plan: ComponentPlan) -> Result<(), RunnerError> {
        self.with_its_watcher(plan, World::ports_to_get, World::gets_its_plan)
    }

    /// The inputs of the definition that are not connected, because a component at an end had no
    /// plan and the log had no such input. An input leaves this list when [`Self::connect`]
    /// makes it, or when a component at an end is removed.
    ///
    /// # Errors
    ///
    /// Refuses a runner that is closed or whose store has failed.
    pub fn inputs_not_connected(&self) -> Result<Vec<Input>, RunnerError> {
        Ok(self.world()?.inputs_not_connected())
    }

    /// Connects an IN port of a reader that holds nothing: one whose object has never run,
    /// which stays, or one without an object. In a logged graph the data of a reader that has
    /// run outlives its object (LG2), so that reader is erased first, with [`Self::leaves`]
    /// (LG3).
    ///
    /// # Errors
    ///
    /// Refuses a port that is not there, an IN port that has a sender, a reader that has run
    /// and has its object or, in a logged graph, its data ([`RunnerError::ReaderHasRun`]), a
    /// second connection from one OUT port to one reader, a cycle (K6), and a place holder as
    /// the reader, or as the sender with a port that the log lacks ([`RunnerError::HasNoPlan`]).
    pub fn connect(&self, input: &Input) -> Result<(), RunnerError> {
        let ports = |world: &World, input: &&Input| world.ports_to_connect(input);
        self.with_its_watcher(input, ports, World::connect)
    }

    /// Takes away a connection of a reader that holds nothing, as [`Self::connect`] makes one.
    /// A reader that is in error for it stays so until a person starts it, whoever sends on that
    /// IN port then (G9).
    ///
    /// # Errors
    ///
    /// Refuses a connection that is not there, and a reader that has run and has its object
    /// or, in a logged graph, its data ([`RunnerError::ReaderHasRun`]).
    pub fn disconnect(&self, input: &Input) -> Result<(), RunnerError> {
        self.world()?.disconnect(input)
    }

    /// P5: the sender of an input was removed, and is in the graph again as another
    /// component. The reader has run, and keeps its object: the input `gone` becomes the
    /// input `back`, at the same IN port. Its next start is a complete one (B6): it begins
    /// again by its way of starting, and its readers follow (B7).
    ///
    /// In a logged graph the reader is erased in the log before that (LG3). It is one call:
    /// nothing else happens between its writes.
    ///
    /// For a reader that holds nothing this is [`Self::disconnect`] and [`Self::connect`]: one
    /// that has never run, or that has no object in a memory graph. In a logged graph a reader
    /// that has run and has no object still has its data (LG2), and is erased as above.
    ///
    /// # Errors
    ///
    /// Refuses an input that is not there, another IN port, a sender that has not left the
    /// graph, a reader that works or whose stop has not returned, a state store that cannot
    /// be emptied, a second connection from one OUT port to one reader, and a cycle (K6).
    pub fn sender_is_back(&self, gone: &Input, back: &Input) -> Result<(), RunnerError> {
        self.world()?.sender_is_back(gone, back)
    }

    /// B3, P5: the component names this bootstrap provider from now on, or none while its
    /// provider is not in the graph. Nothing else changes: it keeps its object and its data,
    /// also when it has run, and with no provider it does not start (T2).
    ///
    /// It never waits for the store of a logged graph. When another plan of the component does,
    /// the component comes back with this provider.
    ///
    /// # Errors
    ///
    /// Refuses a component that works, one whose plan starts from its inputs or empty, and
    /// a provider that is not there, or whose removal was taken and waits for the store.
    pub fn names_provider(
        &self,
        id: &ComponentId,
        provider: Option<ComponentId>,
    ) -> Result<(), RunnerError> {
        let start = provider.map_or(Start::FromMissingProvider, Start::FromProvider);
        self.at(id, |world, at| world.names_provider(at, start))
    }

    /// The component gets another plan, before it runs for the first time: another way to
    /// start, other buffers, another window, other stores, another name. It keeps its
    /// connections, and its switch as the user left it (G3): `switched_on` says nothing here.
    ///
    /// A plan that names the bootstrap provider in the place of
    /// [`Start::FromMissingProvider`], or names another
    /// one, is always taken: an object that is built stays, and the readers can run. So is
    /// one with other stores, but an object that is built keeps its index store.
    ///
    /// In the flow another kind of start, another size or another window is a component
    /// that goes and comes back. So it needs a component without an object
    /// whose readers have never run. For a component that has an object, or has run, the way is
    /// [`Self::prepares`] and [`Self::built_with`]. What [`Self::graph_side`] gave before is
    /// refused then.
    ///
    /// In a logged graph the log can have something of a component that has never run: of an object
    /// that has gone, or of its ports for notices, which no host can name. That is erased first
    /// (LG3).
    ///
    /// # Errors
    ///
    /// Refuses a component that has run, that has left the graph or that has an object or a
    /// reader as said above; another role; other ports; and what [`Self::add`] refuses in a plan.
    /// In a logged graph a component that goes on from the log in a new process counts as one that
    /// has run. So does a source, or a reader that never had its starting data, whose erase was open
    /// when the last process ended: the log does not show that. [`Self::gets_its_place`] is for both.
    pub fn replan(&self, plan: ComponentPlan) -> Result<(), RunnerError> {
        self.with_its_watcher(plan, World::ports_to_replan, World::replan)
    }

    /// The component has another name, in every message and answer from now on. This is
    /// for a component in any state, and nothing changes in the flow. An object keeps the
    /// name that its `Build` gave it.
    ///
    /// It never waits for the store of a logged graph. When another plan of the component does,
    /// the component comes back with this name.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn renamed(&self, id: &ComponentId, name: impl Into<String>) -> Result<(), RunnerError> {
        let name = name.into();
        self.at(id, |world, at| world.renamed(at, name.into()))
    }

    /// Forgets a component that has no object and no reader, with its inputs. In a logged graph
    /// its data is erased before that, with [`Self::leaves`] (LG3). Only the data of a place holder
    /// ([`WholeGraph::without_a_plan`]) is erased here.
    ///
    /// # Errors
    ///
    /// Refuses a component that has an object or a reader and, in a logged graph, one that has a
    /// plan and its data. That is also a source, or a reader that never had its starting data,
    /// whose erase was open when the last process ended: the log does not show that.
    pub fn remove(&self, id: &ComponentId) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.remove(at))?;
        self.tasks.lock_recover().remove(id);
        Ok(())
    }

    // ---- The life of a component

    /// The graph's side of the contract, to build an object with. It cannot push:
    /// a source gets one that can with each `run`.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn graph_side(&self, id: &ComponentId) -> Result<Arc<dyn GraphSide>, RunnerError> {
        let (at, owner) = self.at(id, |world, at| Ok((at, world.owner(at)?)))?;
        Ok(Arc::new(Side::new(self.shared.clone(), (at, owner))))
    }

    /// The component has a new object. The controller gets it back tied to its number:
    /// it calls the hooks through that, and only that can run. `keeps_data` is what the
    /// component answered when it was asked what the change loses (G6). While the
    /// component has an object, this call is the exchange of the two, and the old one
    /// cannot run any more.
    ///
    /// LG2: the data of a logged graph is that of the graph. So there `true` goes on from it
    /// also without an object before, in a new process and after [`Self::object_gone`]. A
    /// component of which the graph has nothing begins then.
    ///
    /// `record` is for the controller alone, to say whose data this is, and the runner never reads
    /// it. In a logged graph it is in the log beside the data, in the write with which the
    /// component begins, and [`Self::record_of`] gives it back in every later process. It stays
    /// when the component begins again by itself (B6, B7, P5). A memory graph writes none.
    ///
    /// # Errors
    ///
    /// Gives the object back when its role is not the one of the plan, for a component whose
    /// work has not ended, one whose ports
    /// need other inputs than it has, and one whose state store cannot be emptied. So it
    /// does with `keeps_data` for a component of a memory graph that has no object and no data that
    /// waits for one ([`Self::object_gone_data_stays`]), and for one whose state is not known.
    // The object is what the controller must not lose.
    #[allow(clippy::result_large_err)]
    pub fn built(
        &self,
        id: &ComponentId,
        object: ComponentObject,
        keeps_data: bool,
        record: Option<Arc<[u8]>>,
    ) -> Result<BuiltObject, NotBuilt> {
        let role = object.role();
        match self.at(id, |world, at| world.built(at, role, keeps_data, record)) {
            Ok(number) => Ok(BuiltObject {
                component: id.clone(),
                number,
                object,
            }),
            Err(error) => Err(NotBuilt { error, object }),
        }
    }

    /// The component would lose something if it began again: it has run, in this process or, in a
    /// logged graph, in an earlier one, or it is in error (G9). `false` for one that was built and
    /// never started, one that has no object in a memory graph, and one that was erased.
    ///
    /// It never waits for the store. While the rest of another call does, the answer is the one
    /// after that call for a component that it erases.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn has_something_of(&self, id: &ComponentId) -> Result<bool, RunnerError> {
        self.at(id, |world, at| Ok(world.has_something_of(at)))
    }

    /// The record of the data that the component has: the one that the log had, or that the
    /// controller gave last. None for a component without data, and for one that has left the graph.
    /// After a crash between the erase of a component and its new beginning there is none either.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn record_of(&self, id: &ComponentId) -> Result<Option<Arc<[u8]>>, RunnerError> {
        self.at(id, |world, at| world.record_of(at))
    }

    /// The component goes on with its data, which has this record from now on: its object is about
    /// to get new settings, for example. In a logged graph the next write of the component has it,
    /// so what the component makes from now on is never in the log without it. This adds no write,
    /// and never waits for the store.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn has_record(&self, id: &ComponentId, record: Arc<[u8]>) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.has_record(at, Some(record)))
    }

    /// The same when the next process would not take the data with the record that the log has. The
    /// component can write nothing for long, so the record gets a write of its own. This never
    /// waits for the store either: the write goes onto the line in its turn.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn has_record_at_once(
        &self,
        id: &ComponentId,
        record: Arc<[u8]>,
    ) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.has_record_at_once(at, record))
    }

    /// G6, UF2: checks another plan and other inputs for a component that has an object, also
    /// while it works. The new object is built beside the old one, with
    /// [`Prepared::graph_side`], and [`Self::built_with`] exchanges the two. Nothing changes
    /// in the graph here, and nothing is reserved: `built_with` checks everything again.
    ///
    /// In a logged graph this is for a component without an object too:
    /// [`Self::gets_its_place`] gives it the plan. The check puts nothing on the line of writes, so
    /// it waits for the store only while the rest of another call does.
    ///
    /// `inputs` are all inputs that the component has from the exchange on.
    /// [`ComponentPlan::switched_on`] says nothing: the switch is the user's (G3). A name that
    /// [`Self::renamed`] gives after this call is later than the one of the plan, and stays.
    ///
    /// ```ignore
    /// let prepared = runner.prepares(plan, inputs)?;
    /// let build = graph_side::build(id, instance, name, identity, prepared.graph_side());
    /// let object = kind.build(&settings, &build)?;
    /// // The old object works until here. It pauses or stops, and then:
    /// let exchanged = runner.built_with(&prepared, object, None)?;
    /// ```
    ///
    /// P7: a reader of an OUT port that the new plan does not have does not refuse this.
    ///
    /// # Errors
    ///
    /// Refuses a component without an object in a memory graph, and one without a plan; another
    /// role; what [`Self::add`] refuses in a plan; what [`Self::connect`] refuses for an input;
    /// an input of another component; and inputs that the ports do not allow.
    pub fn prepares(
        &self,
        plan: ComponentPlan,
        inputs: Vec<Input>,
    ) -> Result<Prepared, RunnerError> {
        let (at, owner, staged) = self.world()?.prepares(plan, inputs)?;
        Ok(Prepared {
            shared: self.shared.clone(),
            place: (at, owner),
            staged: Arc::new(staged),
        })
    }

    /// The component has a new object, and with it the plan and the inputs of `prepared`, in
    /// one step. It begins again (G6): its state is empty, and it takes its places only when
    /// it starts. Its id, its switch (G3), what names it as a bootstrap provider, and a name that
    /// it got after `prepared` was made stay.
    ///
    /// Its readers keep their objects, and those that run go on. They restart completely when it
    /// begins (B7), and the controller does nothing for them. P7: a reader of an OUT port that
    /// goes loses that connection. It must be at rest when it has run, keeps its object, and
    /// restarts completely after it is connected again and started.
    ///
    /// After a refusal nothing has changed, and `prepared` can be used again with the same
    /// object.
    ///
    /// LG3: a logged graph erases what it has of the component and of each reader that loses a
    /// connection, and then they begin. A crash between the two leaves them without data. The
    /// indexes of the component are empty for the new object, and each call of an index that
    /// [`Prepared::graph_side`] gave is refused until this call has returned. `record` is the one
    /// of the new data, as in [`Self::built`].
    ///
    /// # Errors
    ///
    /// Gives the object back for what [`Self::prepares`] refuses, for a component without an
    /// object, for a component whose work has not ended, for an object of another role, for a component that was removed and
    /// added again since, for a state store that cannot be emptied, and for a reader of
    /// a port that goes that has run and is not at rest ([`RunnerError::ReaderHasRun`]).
    // The object is what the controller must not lose.
    #[allow(clippy::result_large_err)]
    pub fn built_with(
        &self,
        prepared: &Prepared,
        object: ComponentObject,
        record: Option<Arc<[u8]>>,
    ) -> Result<Exchanged, NotBuilt> {
        let component = prepared.plan().id.clone();
        let exchanged = match Arc::ptr_eq(&self.shared, &prepared.shared) {
            true => self.with_its_watcher(
                &*prepared.staged,
                |world, staged| world.ports_to_exchange(staged),
                |world, staged, hears| world.exchanges(staged, object.role(), record, hears),
            ),
            false => Err(RunnerError::UnknownComponent(component.clone())),
        };
        match exchanged {
            Ok((number, before)) => Ok(Exchanged {
                object: BuiltObject {
                    component,
                    number,
                    object,
                },
                old_object: before.object,
                old_plan: before.plan,
                old_inputs: before.inputs,
            }),
            Err(error) => Err(NotBuilt { error, object }),
        }
    }

    /// LG3: a component of a logged graph that has no object gets the plan and the inputs of
    /// `prepared`, in one step. What the graph has of it is erased, and it is as one that was
    /// added now. Its next object is built with [`Self::graph_side`], and [`Self::built`] takes
    /// it. Its readers are as in [`Self::built_with`].
    ///
    /// After a refusal nothing has changed, and `prepared` can be used again.
    ///
    /// # Errors
    ///
    /// Refuses what [`Self::prepares`] refuses, a component with an object, one that was removed
    /// and added again since, and a reader of a port that goes that has run and is not at
    /// rest ([`RunnerError::ReaderHasRun`]); and any component of a memory graph.
    pub fn gets_its_place(&self, prepared: &Prepared) -> Result<(), RunnerError> {
        if !Arc::ptr_eq(&self.shared, &prepared.shared) {
            return Err(RunnerError::UnknownComponent(prepared.plan().id.clone()));
        }
        self.with_its_watcher(
            &*prepared.staged,
            |world, staged| world.ports_to_exchange(staged),
            |world, staged, hears| world.gets_its_place(staged, hears),
        )
    }

    /// UF3: the object that was built with `later` is the one of the component: [`Self::built`]
    /// or [`Self::built_with`] has taken it. From now on each call of that index is one of the
    /// index of the component. This comes before [`Self::runs`], and before any hook of the
    /// object that needs the index.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn gives_index(&self, id: &ComponentId, later: &LaterIndex) -> Result<(), RunnerError> {
        self.at(id, |world, at| Ok(world.gives_index(at, later)?))
    }

    /// The component is Running: `start` or `resume` has returned. The runner has
    /// the object until [`Event::WorkEnded`].
    ///
    /// G9: a component that lost its place while it was not Running is reported
    /// as [`Event::Failed`] at once, whoever asks. After that only
    /// [`StartedBy::Person`] ends the error.
    ///
    /// # Errors
    ///
    /// Gives the object back when it is not the one of the component any more, or the
    /// controller has not said that the stop before has returned; when the state is not
    /// known; when the graph asks and a person must; when its plan names no bootstrap
    /// provider yet (T2); and when nobody reads the events.
    #[allow(clippy::result_large_err)]
    pub fn runs(&self, object: BuiltObject, by: StartedBy) -> Result<(), NotStarted> {
        // Before the look at the world, so that `close` waits for the task.
        let piece = self.shared.pieces.one();
        let id = object.component.clone();
        let started = self.at(&id, |world, at| {
            Ok((at, world.runs(at, object.number, by)?))
        });
        let works = match started {
            Ok(works) => works,
            Err(error) => return Err(NotStarted { error, object }),
        };
        let work = work(self.shared.clone(), works, object);
        let task = match &self.shared.task_scope {
            Some(scope) => self.runtime.spawn(whole(scope(&id, work.boxed()), piece)),
            None => self.runtime.spawn(whole(work, piece)),
        };
        let task = task.abort_handle();
        self.tasks.lock_recover().insert(id, task.clone());
        if self.shared.world().is_ok_and(|world| world.is_closed()) {
            task.abort();
        }
        Ok(())
    }

    /// The component is Stopping. The object comes back as
    /// [`Event::WorkEnded`]: after the drain, or at once with
    /// [`StopMode::Abort`] (G4). A call with `Abort` ends a drain that goes on. After
    /// [`Event::Failed`] this is accepted until [`Self::rests`], and changes nothing.
    ///
    /// A drain does each record that was sent before it. When the component loses its
    /// place meanwhile, [`Event::Failed`] says so. A bootstrap provider finishes the
    /// streams that it has begun, and what was asked of it later waits for its next start.
    ///
    /// # Errors
    ///
    /// Refuses a component whose object the runner does not have, and any when nobody
    /// reads the events.
    pub fn stops(&self, id: &ComponentId, mode: StopMode) -> Result<(), RunnerError> {
        let abort = mode == StopMode::Abort;
        self.at(id, |world, at| {
            world.asked_to_leave(at, Lifecycle::Stopping { abort })
        })
    }

    /// The component pauses for a change. Its work ends at once, with no drain,
    /// and the object comes back as [`Event::WorkEnded`].
    ///
    /// # Errors
    ///
    /// Refuses a component whose object the runner does not have, one that has failed
    /// or is stopping, and any when nobody reads the events.
    pub fn pauses(&self, id: &ComponentId) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.asked_to_leave(at, Lifecycle::AtRest))
    }

    /// The component is Stopped or Failed: its `stop` has returned.
    ///
    /// # Errors
    ///
    /// Refuses a component whose work has not ended.
    pub fn rests(&self, id: &ComponentId) -> Result<(), RunnerError> {
        self.at(id, World::rests)
    }

    /// S7: the component is Failed without a failure of its work, because its hook `start` has
    /// failed for example; or it is Failed no more, because a stop has ended that, also after a
    /// failure of its work. Who asks what the component does hears it, and nothing else depends on
    /// it.
    ///
    /// The runner knows a failure of the work itself, and the next [`Self::runs`] ends each
    /// failure. Neither needs this call.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn is_failed(&self, id: &ComponentId, is_failed: bool) -> Result<(), RunnerError> {
        self.at(id, |world, at| Ok(world.is_failed(at, is_failed)?))
    }

    /// This object of the component is disposed, and the component stays in the
    /// graph with none. An object that another one has replaced is not named here.
    ///
    /// In a memory graph the data goes with the object, and so does an error (G5). A logged
    /// graph keeps both: [`Self::built`] with `true` goes on from them (LG2, LG6).
    ///
    /// # Errors
    ///
    /// Refuses a component whose work has not ended, and an object that is not the one
    /// of the component.
    pub fn object_gone(&self, id: &ComponentId, object: ObjectNumber) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.object_gone(at, object))
    }

    /// This object of the component is disposed before the next one is built, and its data
    /// waits for that one: the component answered that the change loses nothing (G6).
    ///
    /// Until [`Self::built`] the component has no object: a reader without its place does not
    /// take it ([`ComponentFlow::senders_without_an_object`], G10), and [`Self::runs`] is
    /// refused. A reader that has its place keeps it, with what the component had sent (G5), and
    /// an error of the component stays with its data (UF5). `built` with `true` goes on with the
    /// data, and with `false` it begins again. [`Self::object_gone`] with the same number gives
    /// the data up.
    ///
    /// In a logged graph this is [`Self::object_gone`]: the data is that of the graph (LG2).
    ///
    /// # Errors
    ///
    /// Refuses a component whose work has not ended, and an object that is not the one
    /// of the component or that is gone already.
    pub fn object_gone_data_stays(
        &self,
        id: &ComponentId,
        object: ObjectNumber,
    ) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.object_gone_data_stays(at, object))
    }

    /// The object of the component is disposed, and the component leaves the
    /// graph for good: **its state is erased**. A shutdown that keeps the data does not
    /// call this ([`Self::close`]). Its buffers stay for its readers until [`Self::remove`] (G5). It comes back
    /// with a new object: [`Self::built`] and [`Self::runs`].
    ///
    /// # Errors
    ///
    /// Refuses a component whose work has not ended, and one whose state store cannot be
    /// emptied.
    pub fn leaves(&self, id: &ComponentId) -> Result<(), RunnerError> {
        self.at(id, World::leaves)
    }

    /// P5: the graph has begun to remove the component, in whatever state it is. Once it works no
    /// more, no reader waits for it, and none waits for a reader of it that has stopped for that
    /// (S1, G5): they go on with what their other senders send. Call it before the
    /// [`Self::stops`] of the removal. It never waits: a logged graph does it in its turn, and the
    /// next process knows nothing of it.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn begins_to_leave(&self, id: &ComponentId) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.is_to_leave(at, true))
    }

    /// The component stays in the graph after all: this takes [`Self::begins_to_leave`] back.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn stays(&self, id: &ComponentId) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.is_to_leave(at, false))
    }

    /// The object that works gets new settings, when only settings with the mark
    /// `live` have changed. `settings_changed` is called between two steps, never
    /// during one, and after a load that goes on, also while the switch is off. `run`
    /// goes on beside it. Nothing changes in the flow (UF4). The answer is
    /// [`Event::SettingsChanged`].
    ///
    /// # Errors
    ///
    /// Refuses a component whose object the runner does not have: the controller
    /// calls `settings_changed` itself then.
    pub fn settings_changed(&self, id: &ComponentId, settings: Value) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.settings_changed(at, settings))
    }

    // ---- The user

    /// F2, G3: the user sets the switch of a component, in any state. A stop ends a drain
    /// that the user asked for at once. The drain of [`Self::stops`] goes on, and the switch
    /// is off when the component runs again.
    ///
    /// # Errors
    ///
    /// Refuses a command for a switch that is there already, and any for a component that
    /// has left the graph.
    pub fn command(&self, id: &ComponentId, command: Command) -> Result<(), RunnerError> {
        self.at(id, |world, at| world.command(at, command))
    }

    /// The flow of a component.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn flow_of(&self, id: &ComponentId) -> Result<ComponentFlow, RunnerError> {
        self.at(id, |world, at| world.flow_of(at))
    }

    /// The readers of an OUT port, for the graph to find the slow ones (S4). A
    /// port that is not there has none.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn readers(&self, id: &ComponentId, port: &str) -> Result<Vec<Reader>, RunnerError> {
        self.at(id, |world, at| {
            Ok(world.readers(at, port).unwrap_or_default())
        })
    }

    /// S4, S7: every port of a component, all at one moment: where the component is at each
    /// of its inputs, and the buffer and the readers of each OUT port.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn ports_of(&self, id: &ComponentId) -> Result<ComponentPorts, RunnerError> {
        self.at(id, |world, at| world.ports_of(at))
    }

    /// S7: what the component does, how full the buffers of its OUT ports are, and how far each
    /// reader of them is behind. It looks at this component and its readers and at nothing else,
    /// so a host can ask it of every component of a large graph, one after the other.
    ///
    /// # Errors
    ///
    /// Refuses a component that is not there.
    pub fn gauges_of(&self, id: &ComponentId) -> Result<ComponentGauges, RunnerError> {
        // It only reads the world: whoever waits for the graph to move is not woken.
        let world = self.world()?;
        Ok(world.gauges_of(world.place(id)?)?)
    }

    /// The Graph Time now (C8).
    pub fn graph_time(&self) -> GraphTime {
        self.shared.now()
    }

    /// Waits until the work of the graph is done, and returns at the first moment when all of
    /// this holds: no component has a record or starting data that it can process; no step,
    /// push, `settings_changed` or commit goes on, and no object is on its way back; and no
    /// notice is due.
    ///
    /// A component that cannot process does not hold it: one that is Stopped, Failed or
    /// waits for a sender, one that waits to take its place until each of its senders has an
    /// object (G10), also with all of its starting data, one whose switch is off, and one whose
    /// bootstrap provider does not work. In a logged graph the store has every step then. Neither does a `run` that goes on, a notice for a later Graph Time, or a record
    /// that waits its window for a sender that lags (C5): only the clock ends these waits.
    ///
    /// It returns how many [`Event`]s were sent to the controller until that moment, so a
    /// controller that reads them in another task knows when it has seen them all.
    ///
    /// It waits for a signal and never looks at a clock of its own. **Its price**: under a
    /// source that never pauses it may never return, so set a limit of time. Dropping it
    /// ends nothing.
    ///
    /// # Errors
    ///
    /// Refuses a runner that is closed or whose store has failed, also while it waits.
    pub async fn idle(&self) -> Result<u64, RunnerError> {
        self.shared.is_idle().await
    }

    // ---- The end

    /// Ends the runner and keeps the data. When it returns, every task of the runner has
    /// ended, each commit that had begun is whole, in the index store and in the state
    /// store, the log has every step, and nothing is written to a store any more. So the host can close the
    /// stores.
    ///
    /// Work that still goes on is dropped at once, and its object does not come back: stop
    /// the components first (the [documentation of the crate](crate), "A shutdown that
    /// keeps the data"). Every later call is refused with [`RunnerError::Closed`].
    ///
    /// It waits as long as an index store does not answer. A host that gives it a limit of
    /// time does not know, after that time, what the store has. It can be called again.
    pub async fn close(&self) {
        self.ends();
        self.shared.pieces.have_ended().await;
    }

    fn ends(&self) {
        self.shared.world_at_the_end().ends();
        for task in self.tasks.lock_recover().values() {
            task.abort();
        }
        // Who waits for the store is told that the runner has ended.
        self.shared.tells_that_the_store_went_on();
    }
}

/// The piece is the last to go, also when the task never had a turn.
fn whole(work: impl Future<Output = ()>, piece: Piece) -> impl Future<Output = ()> {
    let task = (work, piece);
    async move {
        let (work, _piece) = task;
        work.await;
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.ends();
    }
}

impl fmt::Debug for Runner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Runner")
    }
}

#[cfg(test)]
mod tests;
