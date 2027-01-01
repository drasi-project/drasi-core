// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A stand-in for the graph's side of the contract, for tests of one component
//! without a graph.
//!
//! A test of a component in a graph uses the test graph instead: nothing here
//! joins, drains, retries or stores on disk.
//!
//! [`LoneComponent`] is one component with a [`TestSide`] behind it. The side
//! keeps what the component sends and stores, and the test sets what the
//! component sees: the switch, the readers, the size of a buffer and the Graph
//! Time.
//!
//! What the graph refuses, this refuses too: a step before the start or after a failure,
//! a record for a port that the component does not have, a push of a source that does not
//! run, and a push or a present state that does not fit its OUT port. As in the graph, a
//! step for starting data sends nothing.
//!
//! Three things are other than in the graph:
//!
//! - In the graph a record always has the schema of the OUT port that it comes from. Here
//!   it has one only when the test gives it with [`TestSide::set_input_schema`].
//! - A source gives up its turn at every push. In the graph it does so only when a push
//!   would make a reader lose its place.
//! - The metrics of a component ([`Build::metrics`]) count nothing. A wrong name fails the
//!   component here too.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::poll_fn,
    sync::{Arc, Mutex, MutexGuard},
    task::Poll,
    time::Duration,
};

use drasi_core_types::{
    interface::{AccumulatorIndex, SessionControl, SessionGuard},
    sync::MutexExt,
};
use futures_util::{future::BoxFuture, stream::BoxStream, StreamExt, TryStreamExt};
use serde_json::Value;
use tokio::sync::Notify;

use super::{
    graph_side::{self, GraphSide, MarkRecord, ReadInPort, ReadOutPort, ReadPorts, StepWrites},
    Build, Change, Changes, Component, ComponentId, ComponentObject, ComponentType, Data, Error,
    GraphTime, Identity, InPort, IndexHandle, InstanceId, Loss, Need, OutPortSpec, Outputs,
    Planned, Ports, PushError, Reader, Record, RecordId, Result, Row, Schema, SourceTime,
    StartRequest, StateView, StopMode,
};

const DEFAULT_SIZE: usize = 1000;

/// The most changes of starting data in one record, as in the graph.
const CHANGES_IN_A_RECORD: usize = 100;

/// How many notices a component can ask for while the time stands still, before
/// [`LoneComponent::advance`] says that it goes round for ever.
const NOTICES_AT_ONE_TIME: usize = 10_000;

/// What a planned change of a component loses (Rule G6), for a test in which the name
/// of the component does not matter: it is `component`, in the instance `test`.
///
/// New settings that change the names of the ports are a removal and an addition, so the
/// answer is [`Loss::Data`] then, whatever the component says.
///
/// # Errors
///
/// Returns an error for settings that do not fit, or when the component refuses the
/// change.
pub fn loses<C: Component>(
    old: &Value,
    new: &Value,
    inputs_changed: bool,
    transforms_changed: Vec<String>,
) -> Result<Loss> {
    let component = ComponentType::of::<C>()?;
    let loss = component.loss_of(&Planned {
        instance_id: &InstanceId::new("test"),
        name: "component",
        old,
        new,
        inputs_changed,
        transforms_changed,
    })?;
    let ports = (component.ports(old)?, component.ports(new)?);
    Ok(with_ports(loss, &ports.0, &ports.1))
}

/// What a change loses that puts the ports `new` in the place of `old`.
fn with_ports(loss: Loss, old: &Ports, new: &Ports) -> Loss {
    fn names(ports: &Ports) -> [BTreeSet<&str>; 3] {
        [
            ports.in_ports().iter().map(InPort::name).collect(),
            ports.out_ports().iter().map(OutPortSpec::name).collect(),
            ports.notice_ports().iter().map(String::as_str).collect(),
        ]
    }
    let are_the_same = names(old) == names(new)
        && old.has_inputs_of_definition() == new.has_inputs_of_definition();
    if are_the_same {
        loss
    } else {
        Loss::Data
    }
}

/// Something that a component did at its OUT ports.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// It sent a record.
    Push {
        /// The OUT port.
        port: String,
        /// The changes of the record.
        changes: Changes,
    },
    /// It changed the size of a buffer.
    Resize {
        /// The OUT port.
        port: String,
        /// The new size.
        records: usize,
    },
}

/// The graph's side of one component, in memory. It takes each step whole or
/// not at all.
pub struct TestSide {
    ports: Mutex<Arc<Ports>>,
    index: Option<IndexHandle>,
    world: Mutex<World>,
    changed: Notify,
}

/// A notice that is due.
#[derive(Clone)]
struct Notice {
    port: String,
    key: String,
    at: GraphTime,
}

/// What a source said of the log of the outside system, for one OUT port (Rule B4).
#[derive(Clone, Copy, Default)]
struct PortLog {
    /// The position of its last record that had one.
    end: Option<u64>,
    /// The position of its last starting data that had one.
    data_at: Option<u64>,
    /// Whether its pushes have positions: all of them, or none. The first push or the
    /// first starting data with a position decides, until the component begins again.
    has_positions: Option<bool>,
}

impl PortLog {
    fn require(&self, port: &str, position: Option<u64>) -> Result<(), PushError> {
        let last = match (position, self.has_positions) {
            (Some(_), Some(false)) => None,
            (None, Some(true)) => self.end.or(self.data_at),
            (Some(position), _) if self.end.is_some_and(|end| position < end) => self.end,
            _ => return Ok(()),
        };
        Err(PushError::WrongPosition {
            port: port.to_owned(),
            last,
            position,
        })
    }

    fn pushed(&mut self, position: Option<u64>) {
        self.end = position.or(self.end);
        self.has_positions = Some(position.is_some());
    }
}

/// Where a component is between its hooks.
#[derive(Clone, Copy, Default, PartialEq)]
enum Phase {
    Built,
    /// A side without a [`LoneComponent`] is here: the test itself runs the steps.
    #[default]
    Started,
    Paused,
    Stopped,
    /// A step or `run` ended with an error.
    Failed,
    Disposed,
}

#[derive(Default)]
struct World {
    phase: Phase,
    /// `run` ended, or was dropped. A source can send nothing then.
    run_ended: bool,
    logs: BTreeMap<String, PortLog>,
    calls: Vec<Call>,
    /// The position in the outside log of each record, by its OUT port.
    log_positions: BTreeMap<String, Vec<Option<u64>>>,
    /// The Source Time and the changes with their times of each record, by its OUT port.
    timed: BTreeMap<String, Vec<(SourceTime, Changes)>>,
    switched_off: Option<String>,
    sizes: BTreeMap<String, usize>,
    readers: BTreeMap<String, Vec<Reader>>,
    /// The OUT port that each IN port reads.
    senders: BTreeMap<String, OutPortSpec>,
    state: BTreeMap<(String, String), Vec<u8>>,
    /// The notices that the component waits for.
    notices: BTreeMap<(String, String), GraphTime>,
    /// The notice that is on its way, by its port. It stays until its step has
    /// succeeded, and no step can withdraw it.
    on_their_way: BTreeMap<String, Notice>,
    now: GraphTime,
    /// How often the component began again.
    epoch: u64,
    records: u64,
    loads: u64,
}

impl World {
    /// Refuses what only a component that runs and is switched on can do (Rule F3).
    fn require_switched_on(&self) -> Result<(), PushError> {
        match (self.phase, &self.switched_off) {
            (Phase::Started, None) => Ok(()),
            (Phase::Started | Phase::Paused, Some(why)) => Err(PushError::SwitchedOff(why.clone())),
            (Phase::Paused, None) => Err(PushError::SwitchedOff("the component is paused".into())),
            _ => Err(PushError::NotRunning),
        }
    }

    /// A notice that comes now. Each port has at most one on its way, as in the graph,
    /// and the earliest of those comes first.
    fn next_notice(&mut self) -> Option<Notice> {
        let now = self.now;
        let mut due: Vec<_> = self.notices.iter().filter(|(_, at)| **at <= now).collect();
        due.sort_by_key(|(_, at)| **at);
        let mut sent = Vec::new();
        for ((port, key), at) in due {
            if !self.on_their_way.contains_key(port) {
                let (port, key, at) = (port.clone(), key.clone(), *at);
                sent.push((port.clone(), key.clone()));
                self.on_their_way
                    .insert(port.clone(), Notice { port, key, at });
            }
        }
        for place in sent {
            self.notices.remove(&place);
        }
        let next = self.on_their_way.values().min_by_key(|notice| notice.at);
        next.cloned()
    }
}

impl TestSide {
    /// The side of a component with these ports. The switch is on, no port has
    /// a reader, and the Graph Time is zero.
    pub fn new(ports: Ports) -> Self {
        Self {
            ports: Mutex::new(Arc::new(ports)),
            index: None,
            world: Mutex::new(World::default()),
            changed: Notify::new(),
        }
    }

    /// Gives the component this index store. The one who runs the steps opens and
    /// ends its session, as [`LoneComponent`] does.
    #[must_use]
    pub fn with_index(mut self, index: IndexHandle) -> Self {
        self.index = Some(index);
        self
    }

    /// Puts these ports in the place of the ones that it gives back.
    fn replace_ports(&self, ports: Arc<Ports>) -> Arc<Ports> {
        std::mem::replace(&mut *self.ports.lock_recover(), ports)
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock_recover()
    }

    /// Turns the switch off. Each push of a source is refused with `why`, and the
    /// component gets no record and no notice. A step that is under way ends as usual.
    pub fn switch_off(&self, why: impl Into<String>) {
        self.world().switched_off = Some(why.into());
    }

    /// Turns the switch on.
    pub fn switch_on(&self) {
        self.world().switched_off = None;
    }

    /// Sets the readers that the component sees at an OUT port. They stay as
    /// they are when the component pushes.
    pub fn set_readers(&self, port: &str, readers: Vec<Reader>) {
        self.world().readers.insert(port.to_owned(), readers);
    }

    /// Sets the size of the buffer of an OUT port. It is 1000 at first.
    pub fn set_size(&self, port: &str, records: usize) {
        self.world().sizes.insert(port.to_owned(), records);
    }

    /// Sets what the sender behind an IN port carries: the records that
    /// [`LoneComponent`] makes for the port from now on have this schema
    /// ([`Record::schema`]). At first no sender says what it carries.
    pub fn set_input_schema(&self, port: &str, schemas: impl IntoIterator<Item = Schema>) {
        let mut ports = Ports::default();
        let sender = ports.output("out");
        for schema in schemas {
            sender.schema(schema);
        }
        let sender = sender.clone();
        self.world().senders.insert(port.to_owned(), sender);
    }

    /// The ports of the component.
    pub fn ports(&self) -> Arc<Ports> {
        self.ports.lock_recover().clone()
    }

    fn phase(&self) -> Phase {
        self.world().phase
    }

    fn set_phase(&self, phase: Phase) {
        self.world().phase = phase;
    }

    /// Sets the Graph Time. It brings no notice; [`LoneComponent::advance`]
    /// does.
    pub fn set_graph_time(&self, now: GraphTime) {
        self.world().now = now;
    }

    /// Everything that the component did at its OUT ports, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.world().calls.clone()
    }

    /// The records that went to an OUT port, in order.
    pub fn records(&self, port: &str) -> Vec<Changes> {
        let world = self.world();
        let sent = world.calls.iter().filter_map(|call| match call {
            Call::Push { port: to, changes } if to == port => Some(changes.clone()),
            _ => None,
        });
        sent.collect()
    }

    /// The changes of all records that went to an OUT port, in order, as the component
    /// pushed them. A reader gets each one with a time ([`TestSide::timed`]).
    pub fn sent(&self, port: &str) -> Changes {
        self.records(port).concat()
    }

    /// The records of an OUT port as a reader gets them (Rule C8): the Source Time of
    /// each, and its changes, which all have a time.
    ///
    /// The records of one step have one Source Time, on every port: that of the record
    /// that the step was for. A push of a source has the time of its first change. A
    /// change that names no time gets the Graph Time of the push from a source, and the
    /// Source Time of the record from a step. One that names a time keeps it.
    pub fn timed(&self, port: &str) -> Vec<(SourceTime, Changes)> {
        self.world().timed.get(port).cloned().unwrap_or_default()
    }

    /// The position in the outside log that each record of an OUT port was pushed
    /// with, in order ([`super::Push::as_of`]).
    pub fn log_positions(&self, port: &str) -> Vec<Option<u64>> {
        let world = self.world();
        world.log_positions.get(port).cloned().unwrap_or_default()
    }

    /// Waits until an OUT port has got this many records.
    pub async fn wait_for(&self, port: &str, records: usize) {
        loop {
            let changed = self.changed.notified();
            if self.count(port) >= records {
                return;
            }
            changed.await;
        }
    }

    fn count(&self, port: &str) -> usize {
        let world = self.world();
        let pushes = world.calls.iter();
        pushes
            .filter(|call| matches!(call, Call::Push { port: to, .. } if to == port))
            .count()
    }

    /// Takes the writes of a step that the test ran without a [`LoneComponent`], all of
    /// them or nothing.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the first record that does not go.
    pub fn take(&self, writes: StepWrites) -> Result<(), PushError> {
        self.apply(self.checked(writes)?, None, None);
        Ok(())
    }

    /// Takes what a source pushed. As the graph, it looks for the port first, and then
    /// whether the source runs and is switched on.
    fn take_push(&self, writes: StepWrites) -> Result<(), PushError> {
        for (port, _) in &writes.records {
            self.check_port(port)?;
        }
        {
            let world = self.world();
            if world.run_ended {
                return Err(PushError::NotRunning);
            }
            world.require_switched_on()?;
        }
        self.take(writes)
    }

    /// The writes of a step as [`Self::apply`] takes them.
    fn checked(&self, mut writes: StepWrites) -> Result<StepWrites, PushError> {
        let mut records = Vec::new();
        for (port, changes) in writes.records {
            let changes = self.check(&port, changes)?;
            if !changes.is_empty() {
                self.check_position(&port, writes.log_position)?;
                records.push((port, changes));
            }
        }
        writes.records = records;
        Ok(writes)
    }

    /// All pushes to a port have a position, or none has, and it never goes down.
    fn check_position(&self, port: &str, position: Option<u64>) -> Result<(), PushError> {
        let log = self.world().logs.get(port).copied();
        log.unwrap_or_default().require(port, position)
    }

    /// The starting data of an OUT port stands at `position` in the log of its source,
    /// and the last record from before it was asked for stands at `end`.
    fn data_stands_at(&self, port: &str, position: u64, end: Option<u64>) -> Result<()> {
        let mut world = self.world();
        let log = world.logs.entry(port.to_owned()).or_default();
        if log.has_positions == Some(false) {
            return Err(Error::permanent(format!(
                "`{port}`: its starting data has a position in its log, and its pushes have none"
            )));
        }
        log.has_positions = Some(true);
        log.data_at = Some(position);
        match end {
            Some(end) if end > position => Err(Error::permanent(format!(
                "`{port}`: its starting data stands at {position} in its log, before a record \
                 at {end} that has gone: a reader that starts now loses its place"
            ))),
            _ => Ok(()),
        }
    }

    fn take_size(&self, port: &str, records: usize) -> Result<()> {
        self.check_port(port)?;
        if records == 0 {
            return Err(Error::permanent("a buffer holds at least one record"));
        }
        if self.size(port) == records {
            return Ok(());
        }
        let mut world = self.world();
        world.require_switched_on()?;
        world.sizes.insert(port.to_owned(), records);
        world.calls.push(Call::Resize {
            port: port.to_owned(),
            records,
        });
        Ok(())
    }

    /// Takes the writes of a step that has succeeded. `cause` is the Source Time of
    /// the record that the step was for, and a push of a source has none. `came` is the
    /// notice that the step was for, and it is gone now.
    fn apply(&self, writes: StepWrites, cause: Option<SourceTime>, came: Option<Notice>) {
        let mut world = self.world();
        if let Some(notice) = came {
            world.on_their_way.remove(&notice.port);
        }
        let unknown = cause.unwrap_or(SourceTime::from_millis(world.now.as_millis()));
        let first = writes
            .records
            .iter()
            .flat_map(|(_, changes)| changes)
            .next();
        let of_push = first.and_then(Change::time).unwrap_or(unknown);
        let source_time = cause.unwrap_or(of_push);
        for (port, changes) in writes.records {
            let timed = with_times(changes.clone(), unknown);
            let records = world.timed.entry(port.clone()).or_default();
            records.push((source_time, timed));
            let positions = world.log_positions.entry(port.clone()).or_default();
            positions.push(writes.log_position);
            let log = world.logs.entry(port.clone()).or_default();
            log.pushed(writes.log_position);
            world.calls.push(Call::Push { port, changes });
        }
        for (place, value) in writes.state {
            match value {
                Some(value) => world.state.insert(place, value),
                None => world.state.remove(&place),
            };
        }
        for (place, at) in writes.notices {
            match at {
                Some(at) => world.notices.insert(place, at),
                None => world.notices.remove(&place),
            };
        }
        drop(world);
        self.changed.notify_waiters();
    }

    /// Erases the state and the notices, which go together, and begins the numbers of
    /// the records again.
    fn erase(&self) {
        let mut world = self.world();
        world.logs.clear();
        world.state.clear();
        world.notices.clear();
        world.on_their_way.clear();
        world.epoch += 1;
        world.records = 0;
    }
}

impl GraphSide for TestSide {
    /// It gives up its turn once, as the graph does, so that a source that only pushes
    /// does not keep the thread.
    fn push(&self, writes: StepWrites) -> BoxFuture<'static, Result<(), PushError>> {
        let taken = self.take_push(writes);
        Box::pin(async move {
            give_up_turn().await;
            taken
        })
    }

    /// It has no transforms. A step may end after the switch went off, so this does not
    /// look at the switch.
    fn check(&self, port: &str, changes: Changes) -> Result<Changes, PushError> {
        let ports = self.ports();
        let port = out_port(&ports, port)?;
        port.check(&changes)?;
        Ok(changes)
    }

    fn has_notice_port(&self, port: &str) -> bool {
        self.ports().notice_ports().iter().any(|name| name == port)
    }

    fn check_port(&self, port: &str) -> Result<(), PushError> {
        out_port(&self.ports(), port).map(|_| ())
    }

    fn would_lose_a_reader(&self, port: &str) -> bool {
        let size = self.size(port);
        self.readers(port)
            .iter()
            .any(|reader| reader.behind >= size)
    }

    fn readers(&self, port: &str) -> Vec<Reader> {
        self.world().readers.get(port).cloned().unwrap_or_default()
    }

    fn size(&self, port: &str) -> usize {
        let world = self.world();
        world.sizes.get(port).copied().unwrap_or(DEFAULT_SIZE)
    }

    fn resize(&self, port: &str, records: usize) -> BoxFuture<'static, Result<()>> {
        let resized = self.take_size(port, records);
        Box::pin(std::future::ready(resized))
    }

    fn graph_time(&self) -> GraphTime {
        self.world().now
    }

    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>> {
        let place = (map.to_owned(), key.to_owned());
        let value = self.world().state.get(&place).cloned();
        Box::pin(std::future::ready(Ok(value)))
    }

    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
        let world = self.world();
        let entries = world.state.iter().filter(|((name, _), _)| name == map);
        let entries: Vec<_> = entries
            .map(|((_, key), value)| Ok((key.clone(), value.clone())))
            .collect();
        futures_util::stream::iter(entries).boxed()
    }

    fn index(&self) -> Result<IndexHandle> {
        let ports = self.ports();
        if !asks_for(&ports, Need::IndexStore) && !asks_for(&ports, Need::Archive) {
            return Err(Error::permanent(
                "the component has no index store: ask for one with `ports.needs(Need::IndexStore)`",
            ));
        }
        let index = self.index.clone();
        index.ok_or_else(|| Error::permanent("this test side has no index store"))
    }
}

/// Gives each change that has no time this one. The items stay shared.
fn with_times(changes: Changes, unknown: SourceTime) -> Changes {
    let timed = changes.into_iter().map(|change| match change.time() {
        Some(_) => change,
        None => change.at(unknown),
    });
    timed.collect()
}

fn out_port<'a>(ports: &'a Ports, port: &str) -> Result<&'a OutPortSpec, PushError> {
    let declared = ports.out_ports().iter().find(|out| out.name() == port);
    declared.ok_or_else(|| PushError::NoSuchPort {
        port: port.to_owned(),
    })
}

/// Whether the component asked for this, or says that it uses it.
fn asks_for(ports: &Ports, need: Need) -> bool {
    ports.needed().contains(&need) || ports.accepted().contains(&need)
}

async fn give_up_turn() {
    let mut waited = false;
    poll_fn(|context| {
        if waited {
            return Poll::Ready(());
        }
        waited = true;
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// A step or a `run` that goes on. A panic in it is a failure of the component.
struct Working<'a> {
    side: &'a TestSide,
    is_run: bool,
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        let mut world = self.side.world();
        world.run_ended |= self.is_run;
        if std::thread::panicking() {
            world.phase = Phase::Failed;
        }
    }
}

/// An object that is built, and what goes with it.
struct Built {
    object: ComponentObject,
    ports: Arc<Ports>,
    inputs: Option<Vec<InPort>>,
    settings: Value,
}

/// One component with a [`TestSide`] behind it. The test does what the graph
/// does: it starts the component, gives it records and moves the time.
///
/// The object gets an index store and an identity provider only when its `ports` ask
/// for them. Its state is always there, in memory.
pub struct LoneComponent {
    component: ComponentType,
    side: Arc<TestSide>,
    graph: Arc<dyn GraphSide>,
    object: ComponentObject,
    /// The names that the definition gives to its inputs. None: the test gave none.
    input_names: Option<Vec<String>>,
    /// The IN ports that go with them.
    inputs: Option<Vec<InPort>>,
    settings: Value,
    instance: InstanceId,
    name: String,
    identity: Option<Identity>,
    session: Option<Arc<dyn SessionControl>>,
}

impl LoneComponent {
    /// Builds a component from its settings, and starts it.
    ///
    /// # Errors
    ///
    /// Returns the error of [`LoneComponent::of`] or of [`LoneComponent::start`].
    pub async fn started<C: Component>(settings: Value) -> Result<Self> {
        let mut graph = Self::of::<C>(settings)?;
        graph.start().await?;
        Ok(graph)
    }

    /// Builds a component from its settings. It calls no hook: see
    /// [`LoneComponent::start`].
    ///
    /// # Errors
    ///
    /// Returns the error of the settings, of `ports` or of `build`.
    pub fn of<C: Component>(settings: Value) -> Result<Self> {
        Self::named::<C>(&InstanceId::new("test"), "component", settings)
    }

    /// Builds a component that has this name in this instance. It calls no hook.
    ///
    /// # Errors
    ///
    /// Returns the error of the settings, of `ports` or of `build`.
    pub fn named<C: Component>(instance: &InstanceId, name: &str, settings: Value) -> Result<Self> {
        Self::new::<C>(instance, name, settings, None)
    }

    /// Builds a component that has this index store. It calls no hook.
    ///
    /// Each step is one session of the store. It begins before the step. When the
    /// step succeeds, the session is committed, and then the side takes the other
    /// writes of the step. When the step fails or is dropped, its writes are thrown
    /// away, and then the session is rolled back.
    ///
    /// # Errors
    ///
    /// Returns the error of the settings, of `ports` or of `build`.
    pub fn with_index<C: Component>(
        settings: Value,
        index: IndexHandle,
        session: Arc<dyn SessionControl>,
    ) -> Result<Self> {
        let instance = InstanceId::new("test");
        Self::new::<C>(&instance, "component", settings, Some((index, session)))
    }

    fn new<C: Component>(
        instance: &InstanceId,
        name: &str,
        settings: Value,
        store: Option<(IndexHandle, Arc<dyn SessionControl>)>,
    ) -> Result<Self> {
        let component = ComponentType::of::<C>()?;
        let ports = component.ports(&settings)?;
        let (index, session) = store.unzip();
        check_store(&ports, index.as_ref())?;
        let mut side = TestSide::new(ports);
        side.index = index;
        side.set_phase(Phase::Built);
        let side = Arc::new(side);
        let graph: Arc<dyn GraphSide> = side.clone();
        let build = build_with(graph.clone(), instance, name, None);
        let object = component.build(&settings, &build)?;
        Ok(Self {
            component,
            side,
            graph,
            object,
            input_names: None,
            inputs: None,
            settings,
            instance: instance.clone(),
            name: name.to_owned(),
            identity: None,
            session,
        })
    }

    /// Gives the component the inputs of the definition, by the names of their IN ports.
    /// A component that takes the inputs of the definition ([`Ports::inputs`]) needs
    /// this before its first record. It gets no record through another port.
    ///
    /// # Errors
    ///
    /// Returns the error of [`ReadPorts::in_ports_for`].
    pub fn with_inputs<N: Into<String>>(
        mut self,
        names: impl IntoIterator<Item = N>,
    ) -> Result<Self> {
        let names: Vec<String> = names.into_iter().map(Into::into).collect();
        self.inputs = in_ports(&self.side.ports(), Some(&names))?;
        self.input_names = Some(names);
        Ok(self)
    }

    /// Starts the component: calls `initialize` for an object that was never started,
    /// and then `start`. For one that has failed it first calls `stop`, as the graph does
    /// after a failure, and one that is paused goes on. It does nothing for one that is
    /// started.
    ///
    /// # Errors
    ///
    /// Returns the error of the hook, and a permanent error for an object that is
    /// disposed of.
    pub async fn start(&mut self) -> Result<()> {
        match self.side.phase() {
            Phase::Started => return Ok(()),
            Phase::Paused => return self.resume().await,
            Phase::Failed => self.stop(StopMode::Abort).await?,
            Phase::Built => {
                self.object.any_mut().initialize().await?;
                self.side.set_phase(Phase::Stopped);
            }
            Phase::Stopped => {}
            Phase::Disposed => {
                return Err(Error::permanent(
                    "the object is disposed of: build a new one with `LoneComponent::rebuild`",
                ))
            }
        }
        self.object.any_mut().start().await?;
        self.goes_on();
        Ok(())
    }

    fn goes_on(&self) {
        let mut world = self.side.world();
        world.phase = Phase::Started;
        world.run_ended = false;
    }

    /// Pauses the component. It takes no record, and each push of it is refused, until
    /// [`LoneComponent::resume`]. Drop `run` before, as the graph does. It does nothing
    /// for one that is not started.
    ///
    /// # Errors
    ///
    /// Returns the error of the hook. The component has failed then.
    pub async fn pause(&mut self) -> Result<()> {
        if self.side.phase() != Phase::Started {
            return Ok(());
        }
        self.side.set_phase(Phase::Paused);
        let paused = self.object.any_mut().pause().await;
        self.or_fails(paused)
    }

    /// Lets a component that is paused go on. It does nothing for another one.
    ///
    /// # Errors
    ///
    /// Returns the error of the hook. The component has failed then.
    pub async fn resume(&mut self) -> Result<()> {
        if self.side.phase() != Phase::Paused {
            return Ok(());
        }
        let resumed = self.object.any_mut().resume().await;
        self.or_fails(resumed)?;
        self.goes_on();
        Ok(())
    }

    /// Stops the component. It takes no record until the next
    /// [`LoneComponent::start`]. It does nothing for one that is not started.
    ///
    /// # Errors
    ///
    /// Returns the error of the hook. The component is stopped all the same.
    pub async fn stop(&mut self, mode: StopMode) -> Result<()> {
        if !self.is_to_run() {
            return Ok(());
        }
        self.side.set_phase(Phase::Stopped);
        self.object.any_mut().stop(mode).await
    }

    /// The component was started, and not stopped since.
    fn is_to_run(&self) -> bool {
        matches!(
            self.side.phase(),
            Phase::Started | Phase::Paused | Phase::Failed
        )
    }

    /// Takes the component out of the graph: stops it when it runs, and disposes of the
    /// object. With [`Data::Erase`] its state, its notices and its index go too.
    ///
    /// # Errors
    ///
    /// Returns the error of a hook or of the index store.
    pub async fn dispose(&mut self, data: Data) -> Result<()> {
        self.stop(StopMode::Drain).await?;
        if self.side.phase() != Phase::Disposed {
            self.object.any_mut().dispose(data).await?;
            self.side.set_phase(Phase::Disposed);
        }
        match data {
            Data::Erase => self.erase().await,
            _ => Ok(()),
        }
    }

    /// Changes the settings as the graph does (Rule G6), and returns what that lost.
    /// The component says it: with the marks of its settings, or with `loses`.
    ///
    /// - [`Loss::None`]: the object goes on. It gets the new settings through
    ///   `settings_changed`, when they are other ones, whether or not it is started. After
    ///   a failure a new object goes on with the data instead.
    /// - [`Loss::Object`]: a new object goes on with the data.
    /// - [`Loss::Data`]: the data is erased, and a new object begins again. New settings
    ///   that change the names of the ports always lose this, whatever the component says:
    ///   for the graph they are a removal and an addition.
    ///
    /// The old object is stopped and disposed of, and the new one is started when the
    /// old one was.
    ///
    /// # Errors
    ///
    /// Returns the error of the settings, of `loses`, of a hook or of `build`. The old
    /// object is still there when a new one cannot be built.
    pub async fn change_settings(&mut self, new: Value) -> Result<Loss> {
        let loss = self.component.loss_of(&Planned {
            instance_id: &self.instance,
            name: &self.name,
            old: &self.settings,
            new: &new,
            inputs_changed: false,
            transforms_changed: Vec::new(),
        })?;
        let ports = self.component.ports(&new)?;
        let loss = with_ports(loss, &self.side.ports(), &ports);
        let is_to_run = self.is_to_run();
        let phase = self.side.phase();
        let is_in_use = !matches!(phase, Phase::Failed | Phase::Disposed);
        if loss == Loss::None && (is_in_use || new == self.settings) {
            if new != self.settings {
                self.object.any().settings_changed(new.clone()).await?;
                self.side.replace_ports(Arc::new(ports));
                self.settings = new;
            }
            return Ok(loss);
        }
        let built = self.build(new)?;
        self.dispose(Data::Keep).await?;
        if loss == Loss::Data {
            self.erase().await?;
        }
        self.takes(built);
        if is_to_run {
            self.start().await?;
        }
        Ok(loss)
    }

    /// Builds an object with these settings beside the one that is there, which keeps
    /// its ports.
    fn build(&self, settings: Value) -> Result<Built> {
        let ports = Arc::new(self.component.ports(&settings)?);
        check_store(&ports, self.side.index.as_ref())?;
        let inputs = in_ports(&ports, self.input_names.as_deref())?;
        let identity = self.identity.clone();
        let identity = identity.filter(|_| asks_for(&ports, Need::Identity));
        let build = build_with(self.graph.clone(), &self.instance, &self.name, identity);
        // `build` asks the side for what the new ports need.
        let old = self.side.replace_ports(ports.clone());
        let object = self.component.build(&settings, &build);
        self.side.replace_ports(old);
        Ok(Built {
            object: object?,
            ports,
            inputs,
            settings,
        })
    }

    fn takes(&mut self, built: Built) {
        self.side.replace_ports(built.ports);
        self.side.set_phase(Phase::Built);
        self.object = built.object;
        self.inputs = built.inputs;
        self.settings = built.settings;
    }

    /// Builds a new object that goes on with the data of the old one. It is not started.
    /// The old object is dropped as after a crash: no hook is called.
    ///
    /// # Errors
    ///
    /// Returns the error of the settings, of `ports` or of `build`, and a permanent error
    /// for settings that change the names of the ports, because no data goes on then:
    /// call [`LoneComponent::begin_again`]. The old object is still there then.
    pub fn rebuild(&mut self, settings: Value) -> Result<()> {
        let built = self.build(settings)?;
        if with_ports(Loss::None, &self.side.ports(), &built.ports) != Loss::None {
            return Err(Error::permanent(
                "the new settings change the ports, so the component loses its data: call \
                 `LoneComponent::begin_again`",
            ));
        }
        self.takes(built);
        Ok(())
    }

    /// Begins the component again: erases its state, its notices and its index,
    /// and builds a new object as [`LoneComponent::rebuild`] does. The settings may
    /// change the ports. What it sent stays in the record of the side.
    ///
    /// # Errors
    ///
    /// Returns the error of the settings, of `ports`, of `build` or of the index store.
    /// When the new object cannot be built, nothing is erased and the old one is still
    /// there.
    pub async fn begin_again(&mut self, settings: Value) -> Result<()> {
        let built = self.build(settings)?;
        self.erase().await?;
        self.takes(built);
        Ok(())
    }

    /// Erases everything that the graph keeps for the component.
    async fn erase(&self) -> Result<()> {
        if let Some(index) = &self.side.index {
            let session = self.begin_session().await?;
            index.elements.clear().await?;
            if let Some(archive) = &index.archive {
                archive.clear().await?;
            }
            AccumulatorIndex::clear(&*index.results).await?;
            index.delayed.clear().await?;
            commit(session).await?;
        }
        self.side.erase();
        Ok(())
    }

    fn check_started(&self) -> Result<()> {
        let is = match self.side.phase() {
            Phase::Started => return Ok(()),
            Phase::Failed => "has failed",
            Phase::Paused => "is paused",
            _ => "is not started",
        };
        Err(Error::permanent(format!(
            "the component {is}: call `LoneComponent::start` first"
        )))
    }

    /// The graph asks a component for nothing, and gives it nothing, while it does not
    /// run or its switch is off.
    fn check_switched_on(&self) -> Result<()> {
        self.check_started()?;
        match &self.side.world().switched_off {
            None => Ok(()),
            Some(why) => Err(Error::permanent(format!(
                "the switch of the component is off ({why}): the graph waits until it is on"
            ))),
        }
    }

    /// An error of a step, of `run` or of a hook is a failure of the component.
    fn or_fails<T>(&self, ended: Result<T>) -> Result<T> {
        if ended.is_err() {
            self.side.set_phase(Phase::Failed);
        }
        ended
    }

    fn working(&self, is_run: bool) -> Working<'_> {
        Working {
            side: &self.side,
            is_run,
        }
    }

    async fn begin_session(&self) -> Result<Option<SessionGuard>> {
        Ok(match &self.session {
            Some(session) => Some(SessionGuard::begin(session.clone()).await?),
            None => None,
        })
    }

    /// Sets the identity provider that the next [`LoneComponent::rebuild`] gives to a
    /// component that asks for one with [`Need::Identity`].
    pub fn set_identity(&mut self, identity: Option<Identity>) {
        self.identity = identity;
    }

    /// The graph's side, to see what the component did and to set what it sees.
    pub fn side(&self) -> &TestSide {
        &self.side
    }

    /// The object.
    pub fn object(&self) -> &ComponentObject {
        &self.object
    }

    /// The object, for its hooks.
    pub fn object_mut(&mut self) -> &mut ComponentObject {
        &mut self.object
    }

    /// The outputs that a source gets. As in the graph, they refuse a push before the
    /// start, and after `run` has ended or was dropped.
    pub fn outputs(&self) -> Outputs {
        graph_side::outputs(self.graph.clone())
    }

    /// The state of the component, as its finished steps have it.
    pub fn state(&self) -> StateView {
        graph_side::state_view(self.graph.clone())
    }

    /// Calls `run`, and returns when it ends. Dropping it is what the graph does
    /// before a stop or a pause.
    ///
    /// When `run` ends with [`PushError::SwitchedOff`], that is no error: the graph calls
    /// it again when the switch is on. Here the test does it.
    ///
    /// # Errors
    ///
    /// Returns the error of `run`: the component has failed then, and only
    /// [`LoneComponent::start`] lets it go on. Returns a permanent error for a component
    /// that is not started, and for a bootstrap provider, which has no `run`.
    pub async fn run(&self) -> Result<()> {
        self.check_started()?;
        let working = self.working(true);
        self.side.world().run_ended = false;
        let ended = match &self.object {
            ComponentObject::Source(source) => source.run(&self.outputs()).await,
            ComponentObject::ContinuousModel(model) => model.run().await,
            ComponentObject::Reaction(reaction) => reaction.run().await,
            ComponentObject::Service(service) => service.run().await,
            ComponentObject::BootstrapProvider(_) => {
                return Err(Error::permanent("a bootstrap provider has no `run`"));
            }
        };
        drop(working);
        match ended {
            Err(error) if matches!(error.as_push(), Some(PushError::SwitchedOff(_))) => Ok(()),
            ended => self.or_fails(ended),
        }
    }

    /// Calls `run`, and drops it when an OUT port has got this many records.
    ///
    /// # Errors
    ///
    /// Returns the error of `run`, and a permanent error when `run` ends before the
    /// port has the records.
    pub async fn run_until(&self, port: &str, records: usize) -> Result<()> {
        tokio::select! {
            biased;
            () = self.side.wait_for(port, records) => Ok(()),
            ended = self.run() => {
                ended?;
                match self.side.count(port) {
                    sent if sent >= records => Ok(()),
                    sent => Err(Error::permanent(format!(
                        "`run` ended when `{port}` had {sent} of {records} records"
                    ))),
                }
            }
        }
    }

    /// Gives a record to the component through a port, as one step.
    ///
    /// # Errors
    ///
    /// Returns the error of the step, which is then undone. The component has failed
    /// then, and takes no record until [`LoneComponent::start`]. A record that the graph
    /// would not give is refused, and that is no failure of the component.
    pub async fn step(&self, port: &str, changes: impl Into<Changes>) -> Result<()> {
        self.step_record(self.record(port, changes)).await
    }

    /// Gives this record to the component, as one step. The same record can
    /// come again.
    ///
    /// # Errors
    ///
    /// Returns the error of the step, as [`LoneComponent::step`] does.
    pub async fn step_record(&self, record: Record) -> Result<()> {
        self.one_step(record, None).await
    }

    /// Gives a notice to the component, as one step: one that the component did not
    /// ask for, or that it took back. The graph can bring it too
    /// ([`super::Step::notify_at`]).
    ///
    /// # Errors
    ///
    /// Returns the error of the step, as [`LoneComponent::step`] does.
    pub async fn step_notice(&self, port: &str, key: &str) -> Result<()> {
        let record = self.new_notice(port, key, self.side.graph_time());
        self.one_step(record, None).await
    }

    /// Gives this record to the component, and throws the result of the step away, as
    /// when a stop falls between the end of a step and the graph taking its result. The
    /// record then comes again: give it to [`LoneComponent::step_record`].
    ///
    /// # Errors
    ///
    /// Returns the error of the step, as [`LoneComponent::step`] does.
    pub async fn step_not_taken(&self, record: Record) -> Result<()> {
        self.check_record(&record)?;
        let _working = self.working(false);
        let ended = self.undone_step(record).await;
        self.or_fails(ended)
    }

    async fn undone_step(&self, record: Record) -> Result<()> {
        let session = self.begin_session().await?;
        self.writes_of(record).await?;
        drop(session);
        Ok(())
    }

    async fn one_step(&self, record: Record, came: Option<Notice>) -> Result<()> {
        self.check_record(&record)?;
        let _working = self.working(false);
        let ended = self.taken_step(record, came).await;
        self.or_fails(ended)
    }

    async fn taken_step(&self, record: Record, came: Option<Notice>) -> Result<()> {
        // After a failure, and when this is dropped, `step` goes before `session`.
        let session = self.begin_session().await?;
        let cause = record.source_time();
        let writes = self.writes_of(record).await?;
        commit(session).await?;
        self.side.apply(writes, Some(cause), came);
        Ok(())
    }

    /// Runs one step, and gives what the graph would take from it.
    async fn writes_of(&self, record: Record) -> Result<StepWrites> {
        let is_starting_data = record.is_starting_data();
        let mut step = graph_side::step(&self.graph);
        match &self.object {
            ComponentObject::ContinuousModel(model) => {
                model.step(record, &mut step).await?;
            }
            ComponentObject::Reaction(reaction) => {
                reaction.step(record, &mut step).await?;
            }
            other => return Err(has_no_step(other)),
        }
        let mut writes = self.side.checked(graph_side::writes_of(step))?;
        if is_starting_data {
            writes.records.clear();
        }
        Ok(writes)
    }

    /// Refuses a record that the graph never gives.
    fn check_record(&self, record: &Record) -> Result<()> {
        use ComponentObject::{ContinuousModel, Reaction};
        if !matches!(&self.object, ContinuousModel(_) | Reaction(_)) {
            return Err(has_no_step(&self.object));
        }
        self.check_switched_on()?;
        let ports = self.side.ports();
        let port = record.port();
        let is_notice_port = ports.notice_ports().iter().any(|name| name == port);
        let inputs = self.inputs.as_deref();
        if inputs.is_none() && ports.has_inputs_of_definition() && !record.is_notice() {
            return Err(Error::permanent(format!(
                "the component takes the inputs of the definition: give their names, `{port}` \
                 too, with `LoneComponent::with_inputs`"
            )));
        }
        let inputs = inputs.unwrap_or(ports.in_ports());
        let is_in = inputs.iter().any(|input| input.name() == port);
        match (record.is_notice(), is_notice_port, is_in) {
            (true, true, _) | (false, _, true) => Ok(()),
            (false, true, false) => Err(Error::permanent(format!(
                "only notices come through `{port}`"
            ))),
            (true, false, _) => Err(Error::permanent(format!(
                "no notices come through `{port}`"
            ))),
            (false, false, false) => Err(Error::permanent(format!(
                "the component has no IN port `{port}`"
            ))),
        }
    }

    /// Makes a live record with an id of its own, as a source sends it: a change without
    /// a time gets the Graph Time now, and the record has the time of its first change
    /// (Rule C8).
    pub fn record(&self, port: &str, changes: impl Into<Changes>) -> Record {
        self.new_record(port, changes.into(), self.now(), true)
    }

    /// Gives the component the starting data of a port, as the graph does when a reader
    /// starts: one step for each record of [`LoneComponent::starting_records`].
    ///
    /// # Errors
    ///
    /// Returns the error of the first step that fails, as [`LoneComponent::step`] does.
    pub async fn load(&self, port: &str, changes: impl Into<Changes>) -> Result<()> {
        for record in self.starting_records(port, changes) {
            self.step_record(record).await?;
        }
        Ok(())
    }

    /// Makes the records of one load of starting data, for
    /// [`LoneComponent::step_record`], as the graph does: each has at most 100 changes,
    /// and a new one begins where the time of the changes is another one. A change
    /// without a time has the time 0, so that a new record always updates it (Rule B2).
    pub fn starting_records(&self, port: &str, changes: impl Into<Changes>) -> Vec<Record> {
        let mut parts: Vec<Changes> = Vec::new();
        for change in changes.into() {
            match parts.last_mut() {
                Some(part)
                    if part.len() < CHANGES_IN_A_RECORD
                        && part.first().map(Change::time) == Some(change.time()) =>
                {
                    part.push(change);
                }
                _ => parts.push(vec![change]),
            }
        }
        let (load, from) = {
            let mut world = self.side.world();
            world.loads += 1;
            (world.loads, world.senders.get(port).cloned())
        };
        let reader = component_id(&self.name);
        let records = (1..).zip(parts).map(|(number, changes)| {
            let place = graph_side::position(load, number);
            let id = graph_side::record_id(reader.clone(), port, place, None);
            made(id, port, changes, SourceTime::default(), from.as_ref()).starting_data()
        });
        records.collect()
    }

    /// The Graph Time, as the time of a change.
    fn now(&self) -> SourceTime {
        SourceTime::from_millis(self.side.graph_time().as_millis())
    }

    /// The notice of this key, which was due at `at`.
    fn new_notice(&self, port: &str, key: &str, at: GraphTime) -> Record {
        let due = SourceTime::from_millis(at.as_millis());
        self.new_record(port, vec![Change::insert(Row::new(key))], due, false)
            .notice()
    }

    /// A record with an id of its own, in which each change that has no time gets
    /// `unknown`. A record that no sender made, a notice, has no schema.
    fn new_record(
        &self,
        port: &str,
        changes: Changes,
        unknown: SourceTime,
        is_sent: bool,
    ) -> Record {
        let (place, from) = {
            let mut world = self.side.world();
            world.records += 1;
            let from = world.senders.get(port).filter(|_| is_sent);
            (
                graph_side::position(world.epoch + 1, world.records),
                from.cloned(),
            )
        };
        let id = graph_side::record_id(component_id("sender"), "out", place, None);
        made(id, port, changes, unknown, from.as_ref())
    }

    /// Moves the Graph Time, and gives the component each notice that is due, the
    /// earliest first, until no more is due. `Duration::ZERO` brings the notices
    /// whose time had passed when the component asked for them.
    ///
    /// It brings the notices as the graph does ([`Step::notify_at`]): one for each port at
    /// a time. A step can withdraw one that is due and is not on its way yet, and then it
    /// does not come. While the switch is off no notice comes, and the time goes on.
    ///
    /// # Errors
    ///
    /// Returns the error of the first step that fails, as [`LoneComponent::step`] does.
    /// Its notice, and those after it, stay for the next call. Returns a permanent error
    /// for a component that is not started, and for one that asks for more than 10,000
    /// notices that are due at once: with this time it would never end.
    pub async fn advance(&self, by: Duration) -> Result<()> {
        self.check_started()?;
        let waiting = {
            let mut world = self.side.world();
            world.now = world.now + by;
            if world.switched_off.is_some() {
                return Ok(());
            }
            world.notices.len() + world.on_their_way.len()
        };
        for _ in 0..waiting + NOTICES_AT_ONE_TIME {
            let Some(notice) = self.side.world().next_notice() else {
                return Ok(());
            };
            let record = self.new_notice(&notice.port, &notice.key, notice.at);
            self.one_step(record, Some(notice)).await?;
        }
        match self.side.world().next_notice() {
            None => Ok(()),
            Some(Notice { port, key, .. }) => Err(Error::permanent(format!(
                "{NOTICES_AT_ONE_TIME} new notices came while the time stood still, and `{key}` \
                 of `{port}` is due too: does each notice ask for the next one at once?"
            ))),
        }
    }

    /// Asks for the present state of an OUT port: the position in the outside log
    /// that the component named with [`super::Present::as_of`], and all changes.
    /// As the graph, it does not ask for a port that gives none, and answers with
    /// nothing. No reader skips a record here: a test compares the position with
    /// [`TestSide::log_positions`].
    ///
    /// The first present state with a position, or the first push, says whether the port
    /// has positions: from then on all of them have one, or none has.
    ///
    /// # Errors
    ///
    /// Returns the error of `present_state` or of its stream, a change that does not
    /// fit the port, a position when the pushes of the port have none, and a position
    /// from before the last push: a reader would lose its place there. In the graph all
    /// these are failures of the reader. A component that is not started or is
    /// switched off is refused, because the graph waits with its question, and so is a port
    /// that does not exist.
    pub async fn present_state(&self, port: &str) -> Result<(Option<u64>, Changes)> {
        let ports = self.side.ports();
        let Some(out) = ports.out_ports().iter().find(|out| out.name() == port) else {
            return Err(Error::permanent(format!(
                "the component has no OUT port `{port}`"
            )));
        };
        if !out.gives_state() {
            return Ok((None, Changes::new()));
        }
        self.check_switched_on()?;
        let log = self.side.world().logs.get(port).copied();
        let state = self.state();
        let present = self.object.any().present_state(port, &state).await?;
        let (position, changes) = graph_side::parts_of(present);
        let changes: Changes = changes.try_collect().await?;
        out.check(&changes)?;
        if let Some(position) = position {
            let end = log.and_then(|log| log.end);
            self.side.data_stands_at(port, position, end)?;
        }
        Ok((position, changes))
    }

    /// Asks a bootstrap provider for what a port starts with.
    ///
    /// # Errors
    ///
    /// Returns the error of `provide` or of its stream, or a permanent error for
    /// another role and for a provider that is not started or is switched off.
    pub async fn provide(&self, request: &StartRequest) -> Result<Changes> {
        let ComponentObject::BootstrapProvider(provider) = &self.object else {
            return Err(Error::permanent("only a bootstrap provider has `provide`"));
        };
        self.check_switched_on()?;
        provider.provide(request).await?.try_collect().await
    }
}

fn has_no_step(object: &ComponentObject) -> Error {
    let role = object.role().words();
    Error::permanent(format!("a {role} has no `step`"))
}

/// The IN ports of a component to which the definition gives inputs with these names.
fn in_ports(ports: &Ports, names: Option<&[String]>) -> Result<Option<Vec<InPort>>> {
    let of = |names: &[String]| {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        ports.in_ports_for(&names)
    };
    names.map(of).transpose()
}

/// Refuses a component that needs an index store, or an archive in it, that is not there
/// (Rule K4).
fn check_store(ports: &Ports, index: Option<&IndexHandle>) -> Result<()> {
    let needs = |need| ports.needed().contains(&need);
    if needs(Need::IndexStore) && index.is_none() {
        return Err(Error::permanent(
            "the component needs an index store (`Need::IndexStore`): give one with \
             `LoneComponent::with_index`",
        ));
    }
    if needs(Need::Archive) && index.is_none_or(|index| index.archive.is_none()) {
        return Err(Error::permanent(
            "the component needs an index store with an archive (`Need::Archive`)",
        ));
    }
    Ok(())
}

/// A record in which each change that has no time gets `unknown`. The items of the
/// changes stay shared.
fn made(
    id: RecordId,
    port: &str,
    changes: Changes,
    unknown: SourceTime,
    from: Option<&OutPortSpec>,
) -> Record {
    let changes = with_times(changes, unknown);
    let time = changes.first().and_then(Change::time).unwrap_or(unknown);
    let record = graph_side::record(id, port, changes, time);
    match from {
        Some(from) => record.with_schema(from),
        None => record,
    }
}

fn component_id(name: &str) -> ComponentId {
    ComponentId::predictable([("name", name)])
}

async fn commit(session: Option<SessionGuard>) -> Result<()> {
    if let Some(session) = session {
        session.commit().await?;
    }
    Ok(())
}

fn build_with(
    graph: Arc<dyn GraphSide>,
    instance: &InstanceId,
    name: &str,
    identity: Option<Identity>,
) -> Build {
    graph_side::build(component_id(name), instance.clone(), name, identity, graph)
}
