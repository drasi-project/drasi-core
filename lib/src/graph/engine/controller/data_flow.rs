// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The data of the graph: the one place that calls `drasi-graph-runner`.
//!
//! [`DataFlow`] keeps the runner beside the graph: a component of the contract
//! and a connection between two of them are in the runner when they are in the
//! desired graph ([`follow_graph`]). An operation on one component gets its
//! [`Link`], which gives the object to the runner and takes it back.
//!
//! The runner has the object while the component works. One task for each graph
//! reads the events of the runner and puts each in the mailbox of its component.
//! The mailbox belongs to the component and not to the operation that waits, so an
//! operation that is cancelled loses no object: the next one that needs the object
//! begins with [`Wired::recover`].
//!
//! A component that will get a new object beside the one that it has keeps its place: its
//! ports, its store and its connections are those of the object that works. What the desired
//! graph says of it waits ([`Desired`]) until the runner has exchanged the two objects
//! ([`Wired::built_with`]). The operation that does so has no hold of the graph, so it leaves
//! the new place at the runner's side ([`Running::exchanged`]), and whoever looks at the
//! places next finds them changed ([`DataFlow::places`]).
//!
//! The runner of a logged graph begins with the whole graph and with the log that the store of
//! the graph has, so it begins later: when that store is there ([`logged`]). It keeps a component
//! that has data and no plan, because its plugin is not installed, for example, as a place
//! holder ([`PlaceHolder`]). A call of it can
//! have to wait for the store (L2), and [`Running::calls`] and [`Running::has_room`] are the
//! two forms of the one wait.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, mem,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
};

use drasi_contracts::{
    contract::{
        graph_side::{GraphSide, ReadOutPort as _, ReadPorts as _},
        AnyComponent, ComponentId, ComponentObject, Ports, StopMode,
    },
    sync::MutexExt as _,
    FlowSettings, Role, StartsFrom,
};
use drasi_graph_runner::{
    Command, ComponentFlow, ComponentPlan, ComponentPorts, Doing, EndedBy, Event, Failure,
    GraphClock, IndexStore, Input, LaterIndex, LostInput, ObjectNumber, Options, Prepared,
    PutOffCall, Returned, Runner, RunnerError, SettingsAnswer, StartedBy, Switch, TaskScope,
    Watcher,
};
use im::ordmap::DiffItem;
use serde_json::Value;
use tokio::{
    sync::{mpsc::UnboundedReceiver, oneshot, watch, Notify},
    task::JoinHandle,
};

use super::{later_side::LaterSide, Graph, InstanceSlot};
use crate::graph::{
    component_stores::{self, made_with::Configured, ComponentStore},
    component_type::hook_error,
    engine::{
        node::NodeObject, registry::MetadataChanges, specification::ComponentUpdateExecution,
        Awaited, ComponentSpecification, GraphResult,
    },
    ComponentLifecycle, ComponentRole, DesiredRelationship, EdgeDefinition, GraphError,
    LifecycleError, LogOfGraph, ObservedComponent, ObservedGraph, ResourcePurpose,
};
use crate::observability::{FlowCounters, GaugeTask, ScopedComponent};
pub(super) use logged::{
    lets_the_runner_go, log_goes_on, log_opens, next_of_the_log, waits_for_room, waits_for_the_log,
};

mod logged;

/// Where a slot holds the object of its component.
pub(in crate::graph::engine) enum HeldObject {
    /// The runner does not know it yet: `initialize` has not returned. With the index of an
    /// object that was built before it had its place, which it gets with that.
    New(ComponentObject, Option<LaterIndex>),
    /// The runner knows it, and the slot has it.
    Back {
        object: Returned,
        /// What ended its work, until the hook that comes after that has returned.
        ended_by: Option<EndedBy>,
    },
    /// The runner has it.
    WithTheRunner,
}

impl HeldObject {
    /// The object, for a hook.
    ///
    /// # Errors
    ///
    /// Returns an error while the runner has the object.
    pub(in crate::graph::engine) fn hooks(&mut self) -> anyhow::Result<&mut dyn AnyComponent> {
        match self {
            Self::New(object, _) => Ok(object.any_mut()),
            Self::Back { object, .. } => Ok(object.hooks()),
            Self::WithTheRunner => anyhow::bail!("the runner of the graph has the object"),
        }
    }

    fn take(&mut self) -> Self {
        mem::replace(self, Self::WithTheRunner)
    }

    /// The object from before a change, for the exchange back to it (UF3). A damaged one goes
    /// back too: only the controller knows of the damage.
    pub(super) fn goes_back(&mut self) {
        *self = match self.take() {
            Self::Back { object, .. } => {
                let object = match object {
                    Returned::Whole(object) => object.into_object(),
                    Returned::Damaged { object, .. } => object,
                };
                Self::New(object, None)
            }
            other => other,
        };
    }

    /// The number by which the runner knows the object, when the slot has it.
    pub(super) fn number(&self) -> Option<ObjectNumber> {
        match self {
            Self::Back { object, .. } => Some(object.number()),
            Self::New(..) | Self::WithTheRunner => None,
        }
    }
}

/// What the runner said about one component and nobody has taken yet.
#[derive(Default)]
struct Mail {
    failure: Option<Failure>,
    settings: Option<SettingsAnswer>,
    ended: Option<(Returned, EndedBy)>,
}

/// What the runner said about the work of a component.
enum Said {
    /// What became of new settings.
    Answer(SettingsAnswer),
    End(Ended),
}

/// The end of the work of a component, with its object.
struct Ended {
    object: Returned,
    by: EndedBy,
    failure: Option<Failure>,
}

#[derive(Default)]
struct Mailbox {
    mail: Mutex<Mail>,
    arrived: Notify,
    /// The runner was told that the component is Running, and its work has not ended.
    works: AtomicBool,
    /// The component has run with the data that it has, so its connections cannot change (K2). In a
    /// logged graph the runner says it ([`Places::has_run`]).
    has_run: AtomicBool,
    /// The next object begins again: a change has lost the data (G6). Only in a memory graph. In a
    /// logged one the record of the data says it ([`Wired::built`]), also after the end of the
    /// process.
    begins_again: AtomicBool,
    /// The store of a new object that is not in the runner yet: its exchange has begun and
    /// has not ended.
    of_the_next: Mutex<Option<Arc<ComponentStore>>>,
}

/// While it lives, the flow has followed the state Running of the component.
struct Works<'a>(&'a Mailbox);

impl<'a> Works<'a> {
    fn begins(mailbox: &'a Mailbox, changes: &MetadataChanges) -> Self {
        mailbox.works.store(true, Ordering::Release);
        mailbox.has_run.store(true, Ordering::Release);
        // The status of the graph changes with it (P12).
        changes.notify();
        Self(mailbox)
    }
}

impl Drop for Works<'_> {
    fn drop(&mut self) {
        self.0.works.store(false, Ordering::Release);
    }
}

impl Mailbox {
    fn put(&self, put: impl FnOnce(&mut Mail)) {
        put(&mut self.mail.lock_recover());
        self.arrived.notify_waiters();
    }

    /// Waits until `take` finds something. It takes nothing before that, so it can be
    /// dropped at its await.
    async fn arrives<T>(&self, take: impl Fn(&mut Mail) -> Option<T>) -> T {
        loop {
            let arrived = self.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(taken) = take(&mut self.mail.lock_recover()) {
                return taken;
            }
            arrived.await;
        }
    }

    /// Waits for the next answer to new settings, or for the end of the work. The runner
    /// answers for all settings before the end, so no answer is left for the next work.
    async fn says(&self) -> Said {
        self.arrives(|mail| {
            if let Some(answer) = mail.settings.take() {
                return Some(Said::Answer(answer));
            }
            let (object, by) = mail.ended.take()?;
            // In one moment with the take, for [`FlowView::has_followed`].
            self.works.store(false, Ordering::Release);
            Some(Said::End(Ended {
                object,
                by,
                failure: mail.failure.take(),
            }))
        })
        .await
    }
}

type Told = Arc<Mutex<Vec<Event>>>;
type Mailboxes = Arc<Mutex<BTreeMap<ComponentId, Arc<Mailbox>>>>;

/// The runner, and the task that reads its events.
struct Running {
    runner: Arc<Runner>,
    mailboxes: Mailboxes,
    /// None after its end was seen ([`DataFlow::close`]).
    postman: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    /// How many events of the runner are in the mailboxes.
    delivered: watch::Receiver<u64>,
    /// What the runner told of its readers, for the log.
    told: Told,
    /// The components that the runner has with another place since the last look at the
    /// places.
    exchanged: Mutex<Vec<Moved>>,
    /// The components as they were when the runner heard last which of them are Failed
    /// ([`DataFlow::tells_who_is_failed`]), without those that it got after that.
    seen: Mutex<Components>,
    switches: Arc<Switches>,
    changes: MetadataChanges,
    counters: Counters,
    /// None while the metrics are off.
    gauges: Option<GaugeTask>,
}

/// The switch of each component as the user set it, by ID (G3). The graph has them from its
/// beginning on, before it has a runner (A13), and also those of components that have no place in
/// the flow now: without an object, without a plan, or not in the graph. What the runner cannot
/// take it gets later.
#[derive(Default)]
struct Switches(Mutex<SwitchBook>);

#[derive(Default)]
struct SwitchBook {
    off: BTreeSet<ComponentId>,
    /// None before the graph has one.
    runner: Weak<Runner>,
    /// The commands for which the store had no room ([`WithoutRoom`]). Whoever looks at the places
    /// next finds their components there ([`DataFlow::places`]).
    waits: BTreeMap<ComponentId, Command>,
}

impl Switches {
    /// The instance begins with these switches off. The graph has no component yet.
    fn begins_with(&self, off: BTreeSet<ComponentId>) {
        self.0.lock_recover().off = off;
    }

    /// This is the one place that is told of a change of a switch.
    ///
    /// # Errors
    ///
    /// Returns only that the store has no room, and the command waits then.
    fn command(&self, id: &ComponentId, command: Command) -> Result<(), RunnerError> {
        let mut book = self.0.lock_recover();
        match command {
            Command::Start => book.off.remove(id),
            Command::Stop | Command::Drain => book.off.insert(id.clone()),
        };
        book.tells(id, command)
    }

    fn is_on(&self, id: &ComponentId) -> bool {
        !self.0.lock_recover().off.contains(id)
    }

    fn off(&self) -> BTreeSet<ComponentId> {
        self.0.lock_recover().off.clone()
    }

    /// The graph has this runner from now on, with these components. It began with the switches,
    /// and one can have been set since.
    fn has_a_runner(&self, runner: &Arc<Runner>, components: &[ComponentId]) {
        let mut book = self.0.lock_recover();
        book.runner = Arc::downgrade(runner);
        for id in components {
            book.gives(id);
        }
    }

    /// The runner has an object of the component again, and its switch is as the user set it last.
    /// Returns whether the runner has it: the line can have no room for it.
    fn gives(&self, id: &ComponentId) -> bool {
        self.0.lock_recover().gives(id)
    }

    fn waits_to_drain(&self, id: &ComponentId) -> bool {
        self.0.lock_recover().waits.get(id) == Some(&Command::Drain)
    }

    /// The components whose command waits for room.
    fn who_waits(&self) -> Vec<ComponentId> {
        self.0.lock_recover().waits.keys().cloned().collect()
    }

    /// Gives the command of this component that waits, when it still does.
    ///
    /// # Errors
    ///
    /// Returns only that the store has no room.
    fn gives_what_waits(&self, id: &ComponentId) -> Result<(), RunnerError> {
        let mut book = self.0.lock_recover();
        let waits = book.waits.get(id).copied();
        waits.map_or(Ok(()), |command| book.tells(id, command))
    }
}

impl SwitchBook {
    /// Returns only the error that the store has no room, and the command waits then.
    fn tells(&mut self, id: &ComponentId, command: Command) -> Result<(), RunnerError> {
        self.waits.remove(id);
        let Some(runner) = self.runner.upgrade() else {
            return Ok(());
        };
        match runner.command(id, command) {
            Err(RunnerError::WaitsForTheStore) => {
                self.waits.insert(id.clone(), command);
                return Err(RunnerError::WaitsForTheStore);
            }
            Ok(()) | Err(RunnerError::SwitchIsThere { .. }) => {}
            // It has its switch with its plan, or with its next object.
            Err(RunnerError::UnknownComponent(_) | RunnerError::HasLeft(_)) => {}
            Err(error) => log::debug!("the data flow does not take the switch of {id}: {error}"),
        }
        Ok(())
    }

    /// Returns whether the runner has the switch of the component as the user set it.
    fn gives(&mut self, id: &ComponentId) -> bool {
        let runner = self.runner.upgrade();
        let flow = runner.and_then(|runner| runner.flow_of(id).ok());
        let is_on = !self.off.contains(id);
        let command = if is_on { Command::Start } else { Command::Stop };
        if flow.is_some_and(|flow| flow.switched_on != is_on) {
            return self.tells(id, command).is_ok();
        }
        // What it waited for is so already.
        self.waits.remove(id);
        true
    }
}

/// Counts the data that flows. None while the metrics are off.
type Counters = Option<Arc<FlowCounters>>;

/// The states of the components, as the graph publishes them.
type Components = im::OrdMap<ComponentId, ObservedComponent>;

/// A component that got another place with its new object.
struct Moved {
    id: ComponentId,
    place: Arc<NewPlace>,
    had: OldPlace,
}

/// The place in the flow of a new object that has other ports, another flow or other inputs
/// than the object that works. The runner has checked it, and reserves nothing for it.
pub(super) struct NewPlace {
    prepared: Prepared,
    flow: FlowSettings,
    /// None in a logged graph.
    store: Option<Arc<ComponentStore>>,
}

impl NewPlace {
    /// The graph's side of the component, to build the new object with.
    pub(super) fn graph_side(&self) -> Arc<dyn GraphSide> {
        self.prepared.graph_side()
    }

    /// The store of the new object, to open before the exchange.
    pub(super) fn store(&self) -> Option<Arc<ComponentStore>> {
        self.store.clone()
    }

    fn is_the_one_of(&self, desired: &Desired) -> bool {
        let plan = self.prepared.plan();
        desired.ports.as_ref() == Ok(&plan.ports)
            && desired.flow == self.flow
            && are_the_same(self.prepared.inputs(), &desired.inputs)
    }
}

/// What a place in the flow had of its own, which the object of that place was built with. An
/// object that comes back to such a place needs it again. All else of the place is as the
/// definition says.
#[derive(Clone)]
pub(super) struct OldPlace {
    index: Option<IndexStore>,
    store: Option<Arc<ComponentStore>>,
}

/// Whether they are the same inputs, in whatever order.
fn are_the_same<'a>(some: impl IntoIterator<Item = &'a Input>, others: &[Input]) -> bool {
    let some: Vec<_> = some.into_iter().collect();
    some.len() == others.len() && some.iter().all(|input| others.contains(input))
}

impl Running {
    fn new(
        changes: MetadataChanges,
        clock: Option<GraphClock>,
        counters: Counters,
    ) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Handle::try_current()?;
        let made = Runner::new(runtime, Self::options(clock, counters.clone()))?;
        Ok(Self::over(made, Mailboxes::default(), changes, counters))
    }

    fn options(clock: Option<GraphClock>, counters: Counters) -> Options {
        // The runner asks for the scope where the operation of the component calls it, so
        // the work has the log and the trace of that component.
        let task_scope: TaskScope = Arc::new(|_, work| {
            let scope = crate::observability::WorkerTelemetry::capture();
            Box::pin(async move { scope.scope(work).await })
        });
        Options {
            task_scope: Some(task_scope),
            clock,
            watcher: counters.map(|counters| counters as Arc<dyn Watcher>),
            ..Options::default()
        }
    }

    /// The runner with the task that reads its events. It needs the runtime.
    fn over(
        (runner, events): (Runner, UnboundedReceiver<Event>),
        mailboxes: Mailboxes,
        changes: MetadataChanges,
        counters: Counters,
    ) -> Self {
        let told = Told::default();
        let (counts, delivered) = watch::channel(0);
        let postman = tokio::spawn(deliver(
            (events, counts),
            mailboxes.clone(),
            told.clone(),
            changes.clone(),
            counters.clone(),
        ));
        let runner = Arc::new(runner);
        let gauges = counters.as_ref().map(|it| it.shows_gauges(&runner));
        Self {
            runner,
            mailboxes,
            postman: tokio::sync::Mutex::new(Some(postman)),
            delivered,
            told,
            exchanged: Mutex::default(),
            seen: Mutex::default(),
            switches: Arc::default(),
            changes,
            counters,
            gauges,
        }
    }

    /// Makes this call of the runner, and waits first while the store of a logged graph is as
    /// far behind as it may be (L2). It can be dropped at its await: the call was made, or
    /// nothing has happened.
    ///
    /// # Errors
    ///
    /// Returns the error of the call, and never that it has to wait.
    async fn calls<T>(
        &self,
        mut call: impl FnMut(&Runner) -> Result<T, RunnerError>,
    ) -> Result<T, RunnerError> {
        self.runner.with_room((), |runner, ()| call(runner)).await
    }

    /// Why the store of the log has failed. The runner has ended then, and refuses every call.
    fn why_its_store_failed(&self) -> Option<String> {
        match self.runner.has_its_store() {
            Err(RunnerError::StoreFailed(cause)) => Some(cause.to_string()),
            _ => None,
        }
    }

    /// Ends the runner and the task that reads its events. Nothing works any more when it returns.
    /// It can be called again, also after a call that was cancelled.
    async fn ends(&self) {
        self.runner.close().await;
        let mut postman = self.postman.lock().await;
        if let Some(task) = postman.as_mut() {
            task.abort();
            // The slot keeps the task until its end is seen.
            if let Err(error) = task.await {
                if error.is_panic() {
                    log::error!("The task that reads the events of the runner failed: {error}");
                }
            }
            *postman = None;
        }
        if let Some(gauges) = &self.gauges {
            gauges.ends().await;
        }
    }

    /// The same for a call that takes the object of a component: the object is in its slot
    /// while this waits, so nothing is lost when it is dropped. The caller makes its call
    /// again after it.
    async fn has_room(&self) {
        let mut has_waited = false;
        let waits = |_: &Runner| match mem::replace(&mut has_waited, true) {
            true => Ok(()),
            false => Err(RunnerError::WaitsForTheStore),
        };
        // The call that comes next says what is wrong with the runner.
        let _ = self.calls(waits).await;
    }

    /// Forgets a component without a reader. Returns why the runner does not.
    fn forgets(&self, id: &ComponentId) -> Result<(), RunnerError> {
        match self.runner.remove(id) {
            Ok(()) | Err(RunnerError::UnknownComponent(_)) => {
                self.mailboxes.lock_recover().remove(id);
                if let Some(counters) = &self.counters {
                    counters.forgets(id);
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(postman) = self.postman.get_mut() {
            postman.abort();
        }
        if let Some(counters) = &self.counters {
            counters.ends();
        }
    }
}

async fn deliver(
    (mut events, delivered): (UnboundedReceiver<Event>, watch::Sender<u64>),
    mailboxes: Mailboxes,
    told: Told,
    changes: MetadataChanges,
    counters: Counters,
) {
    let mailbox = |component: &ComponentId| mailboxes.lock_recover().get(component).cloned();
    while let Some(event) = events.recv().await {
        match event {
            Event::Failed {
                component,
                failure,
                loads,
            } => {
                if let Some(counters) = &counters {
                    counters.failed(&component, &failure, loads);
                }
                if let Some(mailbox) = mailbox(&component) {
                    mailbox.put(|mail| mail.failure = Some(failure));
                }
            }
            Event::WorkEnded {
                component,
                object,
                ended_by,
            } => {
                if let Some(mailbox) = mailbox(&component) {
                    mailbox.put(|mail| mail.ended = Some((object, ended_by)));
                }
            }
            // It changes nothing: the component stays Running.
            Event::RunReturned { component, how } => {
                log::debug!("`run` of component {component} returned: {how:?}");
            }
            // Who waits for the starting data of a component hears it from the status.
            Event::Ready { .. } => changes.notify(),
            Event::IsSlow { .. } | Event::LostItsPlace { .. } => {
                told.lock_recover().push(event);
                changes.notify();
            }
            Event::SettingsChanged {
                component,
                answer,
                took,
            } => {
                // Without a time there was no call. The object gets them at rest then, and that is
                // counted there.
                if let Some((counters, took)) = counters.as_ref().zip(took) {
                    counters.reconfigured(&component, &answer, took);
                }
                if let Some(mailbox) = mailbox(&component) {
                    mailbox.put(|mail| mail.settings = Some(answer));
                }
            }
        }
        delivered.send_modify(|events| *events += 1);
    }
}

/// A component, as the runner has it.
struct Member {
    name: String,
    ports: Ports,
    /// What the definition says of its flow: its way to start and the sizes.
    flow: FlowSettings,
    mailbox: Arc<Mailbox>,
    /// The runner took the component.
    is_taken: bool,
    /// Its store. None in a logged graph, whose log has the data of every component, and while
    /// the runner did not take the component.
    store: Option<Arc<ComponentStore>>,
    /// Why the runner does not have it with the ports of the desired graph.
    problem: Option<String>,
    /// It is not in the desired graph, and a reader of it still finishes what it had
    /// sent (G5).
    has_left: bool,
    /// The runner has not heard yet that it left: the store had no room for that.
    leaves_later: bool,
    /// What the desired graph says of it, while it is to get a new object beside the one that
    /// it has. All above is of the object that works.
    desired: Option<Desired>,
    /// What it had before the last exchange, for who keeps the old object.
    had: Option<OldPlace>,
    /// The runner of a logged graph has it without its plan. `problem` says why then, and `ports`
    /// has none, because nobody knows them.
    place_holder: Option<PlaceHolder>,
}

/// A component of a logged graph that had no plan when this process began. The runner keeps its
/// data and its place in the flow (LG2), and it gets no object while the process lives. Only its
/// removal from the definition erases it (LG3).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaceHolder {
    /// It has no plan still, so its build says why.
    HasNoPlan,
    /// The definition has changed, and it has a plan with that. The next process begins with it.
    WaitsForTheNextProcess,
}

/// Why a component that is a place holder is not built, although nothing is wrong with it.
const GOES_ON_LATER: &str =
    "the graph began without this component and keeps its data: it goes on at the next start of \
     the process, with that data when its OUT ports are still the same";

/// The place of a component as the desired graph has it.
struct Desired {
    role: Role,
    ports: Result<Ports, String>,
    flow: FlowSettings,
    inputs: Vec<Input>,
}

impl Member {
    /// A place holder that the graph has.
    fn is_held(&self) -> bool {
        self.place_holder.is_some() && !self.has_left
    }

    fn only_renames_provider(&self, flow: &FlowSettings) -> bool {
        let of_a_provider =
            |flow: &FlowSettings| matches!(flow.starts_from, StartsFrom::Provider(_));
        let same_but_for_it = FlowSettings {
            starts_from: self.flow.starts_from.clone(),
            ..flow.clone()
        } == self.flow;
        !self.has_left
            && self.is_taken
            && of_a_provider(flow)
            && of_a_provider(&self.flow)
            && same_but_for_it
    }

    /// The runner takes the new name in every state of the component.
    fn is_renamed(&mut self, runner: &Runner, id: &ComponentId, name: &str) {
        name.clone_into(&mut self.name);
        if let Err(error) = runner.renamed(id, name) {
            log::error!("The data flow keeps the old name of {id}: {error}");
        }
    }

    /// The runner hears of the provider that `flow` names, or of none.
    fn names_provider(
        &mut self,
        runner: &Runner,
        id: &ComponentId,
        flow: FlowSettings,
    ) -> Result<(), String> {
        let named = runner.names_provider(id, provider_of(&flow).cloned());
        named.map_err(|error| error.to_string())?;
        self.flow = flow;
        Ok(())
    }
}

/// The bootstrap provider that these settings name.
fn provider_of(flow: &FlowSettings) -> Option<&ComponentId> {
    match &flow.starts_from {
        StartsFrom::Provider(provider) => provider.as_ref(),
        _ => None,
    }
}

/// A connection of the desired graph that the runner does not have.
struct Unconnected {
    input: Input,
    why: NotMade,
}

enum NotMade {
    /// It is made when the store has gone on (L2).
    WaitsForRoom,
    /// It is made when this component has its new object: one of its ends, or one that still
    /// has an input which makes a cycle with it.
    AfterTheSwitchOf(ComponentId),
    /// The runner refuses it.
    Refused(String),
}

impl Unconnected {
    fn waits_for_room(&self) -> bool {
        matches!(self.why, NotMade::WaitsForRoom)
    }

    fn comes_after(&self) -> Option<&ComponentId> {
        match &self.why {
            NotMade::AfterTheSwitchOf(id) => Some(id),
            NotMade::WaitsForRoom | NotMade::Refused(_) => None,
        }
    }
}

/// The components of a logged graph for which the runner has to be called again when the store has
/// gone on (L2). None of them is built or started before that, and the graph is Changing (LG1, P12).
#[derive(Default, Clone, PartialEq)]
struct WithoutRoom(BTreeSet<ComponentId>);

impl WithoutRoom {
    /// Makes this call of the runner for `these`. One that finds no room is made by the next follow
    /// ([`next_of_the_log`]), and so is every later call for one of them.
    fn calls<'a, T>(
        &mut self,
        these: impl IntoIterator<Item = &'a ComponentId>,
        call: impl FnOnce() -> Result<T, RunnerError>,
    ) -> Result<T, RunnerError> {
        let these: Vec<_> = these.into_iter().collect();
        let done = match these.iter().any(|id| self.0.contains(*id)) {
            true => Err(RunnerError::WaitsForTheStore),
            false => call(),
        };
        if matches!(done, Err(RunnerError::WaitsForTheStore)) {
            self.0.extend(these.into_iter().cloned());
        }
        done
    }
}

/// Who is in the runner, and the connections there.
#[derive(Default)]
struct Places {
    members: BTreeMap<ComponentId, Member>,
    /// The connections that the runner has. One whose sender is away stays while its reader waits
    /// for that sender: it is the same input when the sender is back (P5, K2).
    inputs: Vec<Input>,
    /// What each component waits for (T2, P7).
    awaited: BTreeMap<ComponentId, Vec<Awaited>>,
    unconnected: Vec<Unconnected>,
    /// The connections that waited for a switch and whose wait is over, for the controller
    /// to publish.
    decided: Vec<Input>,
    /// The same for those that waited for the store.
    have_room_now: Vec<Input>,
    /// They are those of a logged graph, so no component has a store of its own (M1, L1).
    is_logged: bool,
    without_room: WithoutRoom,
}

/// The data flow of one graph. It has no runner until the graph has a component.
#[derive(Default)]
pub(in crate::graph::engine) struct DataFlow {
    running: Option<Arc<Running>>,
    /// Only through [`DataFlow::places`].
    its_places: Mutex<Places>,
    switches: Arc<Switches>,
    /// Asks the controller to publish the status again.
    changes: MetadataChanges,
    /// The Graph Time, when the host gives it.
    clock: Option<GraphClock>,
    counters: Counters,
    /// The log of a logged graph; none in a memory graph.
    log: Option<LogOfGraph>,
    /// How far the opening of that log is.
    its_log: logged::ItsLog,
    /// The components whose indexes are in memory: the definition names no store for them.
    in_memory: BTreeSet<ComponentId>,
}

/// Puts the runner in step with the desired graph: before the first build of its
/// components, and after each change of it.
///
/// It cannot refuse a change, because the change is made already. What the runner
/// does not take is kept: a component without its ports is not built
/// ([`Link::graph_side`]), and a connection that is not there blocks its reader
/// ([`DataFlow::connected`]). A component that switches keeps the place that it has, and
/// follows with its new object. One that waits for its change is not in it yet (UF3). One without
/// an object gets another place here: it leaves a memory graph and comes back, and in a logged
/// graph it stays ([`Places::gets_its_place`]).
///
/// The runner of a logged graph is not made here ([`log_goes_on`]). What it keeps of a component
/// without a plan stays for as long as the graph has the component. A component without a plan of
/// which it has nothing is not in it, as in a memory graph, and comes with its plan.
pub(super) fn follow_graph(graph: &mut Graph) {
    let desired = desired_flow(graph);
    let slots = graph.ids.iter();
    let slots = slots.map(|(id, index)| (id, &graph.components[*index]));
    let with_objects = slots.filter(|(_, slot)| slot.is_constructed());
    let with_objects = with_objects.map(|(id, slot)| (id.clone(), slot.is_switching()));
    let with_objects = with_objects.collect();
    graph.data_flow.changes = graph.metadata_changes.clone();
    graph.data_flow.in_memory = without_a_store(graph);
    let awaited = what_is_awaited(graph);
    graph.data_flow.places().awaited = awaited;
    if graph.data_flow.running.is_none() {
        graph.data_flow.log.clone_from(&graph.snapshot.log);
    }
    if graph.data_flow.counters.is_none() {
        graph.data_flow.counters = FlowCounters::of(&graph.observability.telemetry);
    }
    if let Some(counters) = &graph.data_flow.counters {
        // The labels of a component are made when the runner gets it.
        counters.describes(described(graph));
    }
    graph.data_flow.follow(desired, &with_objects);
}

/// The role and the kind of each component of the desired graph.
fn described(graph: &Graph) -> impl Iterator<Item = ScopedComponent> + '_ {
    graph.order.iter().map(|index| {
        let node = &graph.nodes[*index];
        let specification = graph.snapshot.specifications.get(node.descriptor.id());
        let kind = specification.map(|it| it.implementation.name.as_ref());
        ScopedComponent::described(node.role, &node.descriptor, kind)
    })
}

/// The components for which the definition names no store.
fn without_a_store(graph: &Graph) -> BTreeSet<ComponentId> {
    let names_one = |specification: &ComponentSpecification| {
        let component_type = graph.component_types.get(&specification.implementation);
        let slots = component_type.into_iter();
        let mut slots = slots.flat_map(|it| &it.descriptor().dependencies);
        slots.any(|(slot, requirement)| {
            let bound = specification.dependencies.get(slot);
            requirement.purpose == ResourcePurpose::StateStore
                && bound.is_some_and(|bound| !bound.is_empty())
        })
    };
    let components = graph.snapshot.specifications.iter();
    let without = components.filter(|(_, specification)| !names_one(specification));
    without.map(|(id, _)| id.clone()).collect()
}

/// What each component of the graph waits for.
fn what_is_awaited(graph: &Graph) -> BTreeMap<ComponentId, Vec<Awaited>> {
    let name_of = |id: &ComponentId| graph.snapshot.component_by_id(id).map(|node| &node.name);
    let waits = graph.snapshot.awaiting.iter();
    let waits = waits.map(|(id, parts)| {
        let awaited = parts.iter().filter_map(|part| part.by_name(name_of));
        (id.clone(), awaited.collect())
    });
    waits.collect()
}

/// The desired graph, with all that it says without the plugins.
#[derive(Clone)]
struct DesiredFlow {
    /// The components whose type can say their ports, each after its bootstrap provider.
    wanted: Vec<Wanted>,
    /// The other ones.
    left_out: Vec<LeftOut>,
    /// Every connection, also one with a component at an end that has no plan.
    inputs: Vec<Input>,
}

/// A component whose type cannot say its ports now, so that it has no plan for the runner. The
/// runner of a logged graph gets it all the same, to keep what the log has of it (LG2).
#[derive(Clone)]
struct LeftOut {
    id: ComponentId,
    name: String,
    role: Role,
    flow: FlowSettings,
    why: String,
}

impl DesiredFlow {
    /// Every component, with its name and what the definition says of its flow.
    fn each(&self) -> impl Iterator<Item = (&ComponentId, &String, &FlowSettings)> {
        let wanted = self.wanted.iter();
        let wanted = wanted.map(|(id, name, .., flow)| (id, name, flow));
        let left_out = self.left_out.iter();
        wanted.chain(left_out.map(|it| (&it.id, &it.name, &it.flow)))
    }
}

fn desired_flow(graph: &Graph) -> DesiredFlow {
    let (mut wanted, mut left_out) = (Vec::new(), Vec::new());
    for index in &graph.order {
        let node = &graph.nodes[*index];
        let id = node.descriptor.id();
        let (name, role) = (node.name.to_string(), node.role.into());
        let flow = node.descriptor.flow().clone();
        let mut leaves_out = |why: String| {
            left_out.push(LeftOut {
                id: id.clone(),
                name: name.clone(),
                role,
                flow: flow.clone(),
                why,
            });
        };
        if graph.waits_for_its_change(id).is_some() {
            leaves_out("it waits for its change".to_owned());
            continue;
        }
        let Some(specification) = graph.snapshot.specifications.get(id) else {
            leaves_out("the graph has no settings of it".to_owned());
            continue;
        };
        let kind = &specification.implementation;
        let Some(component_type) = graph.component_types.get(kind) else {
            leaves_out(format!("its kind `{}` is not registered", kind.name));
            continue;
        };
        let ports = component_type.ports(specification);
        let ports = ports.map_err(|error| format!("{error:#}"));
        wanted.push((id.clone(), name, role, ports, flow));
    }
    let edges = graph.snapshot.edges.iter();
    let edges = edges.filter(|edge| {
        // A provider is no sender (A10): the way to start of its reader names it.
        let from = graph.ids[&edge.definition.from.component];
        graph.nodes[from].role != ComponentRole::BootstrapProvider
    });
    let inputs = edges.map(|edge| input_of(&edge.definition)).collect();
    DesiredFlow {
        wanted,
        left_out,
        inputs,
    }
}

/// The edges whose connections are among these.
fn those_of<'a>(
    inputs: &[Input],
    edges: impl IntoIterator<Item = &'a DesiredRelationship>,
) -> Vec<&'a DesiredRelationship> {
    if inputs.is_empty() {
        return Vec::new();
    }
    let edges = edges.into_iter();
    let edges = edges.filter(|edge| inputs.contains(&input_of(&edge.definition)));
    edges.collect()
}

fn input_of(edge: &EdgeDefinition) -> Input {
    let (from, to) = (&edge.from, &edge.to);
    Input {
        reader: to.component.clone(),
        in_port: to.port.to_string(),
        sender: from.component.clone(),
        out_port: from.port.to_string(),
    }
}

pub(super) fn has_out_port(ports: &Ports, name: &str) -> bool {
    ports.out_ports().iter().any(|port| port.name() == name)
}

fn has_no_place(id: &ComponentId, why: anyhow::Error) -> GraphError {
    GraphError::Component {
        component: id.clone(),
        operation: "prepare its place in the data flow",
        source: LifecycleError::terminal(why).into(),
    }
}

type Wanted = (
    ComponentId,
    String,
    Role,
    Result<Ports, String>,
    FlowSettings,
);

impl DataFlow {
    /// A data flow whose Graph Time follows this clock, when there is one.
    pub(in crate::graph::engine) fn with_clock(clock: Option<GraphClock>) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    /// `with_objects` are the components that have an object, each with whether it is to get
    /// another one beside that.
    fn follow(&mut self, desired: DesiredFlow, with_objects: &BTreeMap<ComponentId, bool>) {
        if desired.wanted.is_empty() && self.places().members.is_empty() {
            return;
        }
        let running = match &self.running {
            // The next runner begins with the whole graph ([`super::begins_anew`]).
            Some(running) if running.why_its_store_failed().is_some() => return,
            Some(running) => running.clone(),
            // It begins with its log and the whole graph ([`log_goes_on`]).
            None if self.log.is_some() => return,
            None => match Running::new(
                self.changes.clone(),
                self.clock.clone(),
                self.counters.clone(),
            ) {
                Ok(running) => self.has_a_runner(running),
                Err(error) => {
                    // Nothing can be built without a runner, and the build says so.
                    log::error!("The data flow of the graph did not begin: {error:#}");
                    return;
                }
            },
        };
        let mut places = self.places();
        let without = match places.members.values().any(Member::is_held) {
            true => match self.tries(&desired) {
                Ok(tried) => tried.without,
                Err(error) => {
                    log::error!("The data flow does not follow the graph: {error:#}");
                    return;
                }
            },
            false => BTreeMap::new(),
        };
        // An exchange that failed is tried again, so its component waits still.
        let waits = with_objects.iter().filter(|(id, switches)| {
            let member = places.members.get(*id);
            member.is_some_and(|member| {
                !member.has_left && member.is_taken && (**switches || member.desired.is_some())
            })
        });
        let waiting = waits.map(|(id, _)| id.clone()).collect();
        let before = places.without_room.clone();
        places.follow(&running, desired, &without, (&waiting, with_objects));
        if places.without_room != before {
            self.changes.notify();
        }
    }

    /// The graph has this runner from now on, with the components of its places.
    fn has_a_runner(&mut self, mut running: Running) -> Arc<Running> {
        running.switches = self.switches.clone();
        let components: Vec<_> = self.places().members.keys().cloned().collect();
        self.switches.has_a_runner(&running.runner, &components);
        self.running.insert(Arc::new(running)).clone()
    }

    /// The places, as the runner has them now.
    fn places(&self) -> MutexGuard<'_, Places> {
        let mut places = self.its_places.lock_recover();
        if let Some(running) = &self.running {
            let moved = mem::take(&mut *running.exchanged.lock_recover());
            for moved in moved {
                places.moves(running, moved);
            }
            places.without_room.0.extend(running.switches.who_waits());
        }
        places
    }
}

impl Places {
    /// `waiting` are the components that switch: each keeps the place that it has. They are among
    /// those `with_objects`. `without` says of the components without a plan why they have none. It
    /// is looked at for the place holders only.
    ///
    /// In a memory graph a component without an object has no data, so one that gets another place
    /// leaves the flow and comes back. In a logged graph it has its data still, and so have its
    /// readers. There it stays, and gets the other place in one call when everything else is there,
    /// which erases its data (LG3, [`Self::gets_its_place`]).
    ///
    /// The store of a logged graph can have no room for a call of the runner. So each call that
    /// can wait goes through [`WithoutRoom::calls`], and this is called again for what is left.
    fn follow(
        &mut self,
        running: &Running,
        desired: DesiredFlow,
        without: &BTreeMap<ComponentId, String>,
        (waiting, with_objects): (&BTreeSet<ComponentId>, &BTreeMap<ComponentId, bool>),
    ) {
        let runner = &running.runner;
        self.without_room = WithoutRoom::default();
        let held = self.holds_places(runner, &desired, without);
        let DesiredFlow {
            mut wanted,
            mut inputs,
            ..
        } = desired;
        wanted.retain(|(id, ..)| !held.contains_key(id));
        let known: BTreeSet<_> = wanted
            .iter()
            .map(|(id, ..)| id)
            .chain(held.keys())
            .collect();
        inputs.retain(|input| known.contains(&input.reader) && known.contains(&input.sender));
        let names_again = self.unnames_providers_of_place_holders(runner, &wanted, &held);
        let renamed = self.unnames_providers(runner, &wanted, &held, waiting);
        self.has_again(&wanted);

        // What has left the graph goes, and so does what the runner did not take. In a memory graph
        // what gets other ports, another way to start or other sizes goes too, and comes again. Its
        // readers go on with what it had sent until they have no object (G5): the plan of the
        // change disposes the object of a reader that has run and gets other connections (K2).
        let ports: BTreeMap<_, _> = wanted
            .iter()
            .map(|(id, _, _, ports, flow)| (id, (ports, flow)))
            .collect();
        for (id, member) in &mut self.members {
            let is_gone = !ports.contains_key(id) && !held.contains_key(id);
            if is_gone && (!member.has_left || member.leaves_later) {
                member.has_left = true;
                // A component without an object had no `dispose`. For a place holder this is
                // its erasure (LG3).
                let left = self.without_room.calls([id], || runner.leaves(id));
                member.leaves_later = matches!(left, Err(RunnerError::WaitsForTheStore));
                match left {
                    // One that comes again under this ID is a new one, and has not run.
                    Ok(_) => member.mailbox.has_run.store(false, Ordering::Release),
                    Err(error) => log::debug!("{id} leaves the data flow later: {error}"),
                }
            }
        }
        let is_logged = self.is_logged;
        let stays = |id: &ComponentId, member: &Member| {
            let has_its_place = || matches!(ports.get(id), Some((Ok(ports), flow)) if *ports == member.ports && **flow == member.flow);
            renamed.contains(id)
                || waiting.contains(id)
                || held.contains_key(id)
                || !member.has_left
                    && (is_logged && member.is_taken && ports.contains_key(id) || has_its_place())
        };
        let goes: BTreeSet<_> = self
            .members
            .iter()
            .filter(|(id, member)| !stays(id, member))
            .map(|(id, _)| id.clone())
            .collect();
        let changes = |input: &Input| goes.contains(&input.reader) || goes.contains(&input.sender);
        let mut returns = self.returns(runner, &inputs, &goes, (&wanted, waiting));
        let in_one_call = self.in_one_call(runner, &wanted, (with_objects, &renamed));
        // The runner would take the input away from a reader that holds no place there: one that
        // has not begun to read since its sender was away before.
        let waits = self
            .inputs
            .iter()
            .filter(|input| !goes.contains(&input.reader) && self.waits_for_its_sender(input));
        let waits: Vec<_> = waits.cloned().collect();
        let mut goes_later = Vec::new();
        self.inputs.retain(|input| {
            // An object that works reads what it read until the new one is there.
            let goes_on = inputs.contains(input) || waiting.contains(&input.reader);
            if goes_on && !changes(input)
                || returns.iter().any(|(old, _)| old == input)
                || waits.contains(input)
                || in_one_call.contains(&input.reader)
            {
                return true;
            }
            let ends = [&input.reader, &input.sender];
            let gone = self.without_room.calls(ends, || runner.disconnect(input));
            if matches!(gone, Err(RunnerError::WaitsForTheStore)) {
                goes_later.push(input.clone());
            }
            gone.is_err()
        });
        for id in goes {
            // It is removed when its readers read the one that came in its place.
            if returns.iter().any(|(old, _)| old.sender == id) {
                continue;
            }
            match self.without_room.calls([&id], || running.forgets(&id)) {
                Ok(()) => drop(self.members.remove(&id)),
                Err(RunnerError::WaitsForTheStore) => {}
                // It is asked again at the next change.
                Err(error) => {
                    if let (Some(member), true) =
                        (self.members.get_mut(&id), ports.contains_key(&id))
                    {
                        member.problem = Some(error.to_string());
                        if let Some(place_holder) = &mut member.place_holder {
                            // It was removed, and its reader has what it had sent.
                            *place_holder = PlaceHolder::WaitsForTheNextProcess;
                        }
                    }
                }
            }
        }

        let mut names_a_provider = Vec::new();
        let mut places = Vec::new();
        for (id, name, role, ports, flow) in wanted {
            if let Some(member) = self.members.get_mut(&id) {
                if member.is_taken {
                    member.is_renamed(runner, &id, &name);
                    member.desired = waiting.contains(&id).then(|| Desired {
                        role,
                        ports: ports.clone(),
                        flow: flow.clone(),
                        inputs: {
                            let its = inputs.iter().filter(|input| input.reader == id);
                            its.cloned().collect()
                        },
                    });
                    if renamed.contains(&id) {
                        names_a_provider.push((id.clone(), flow.clone()));
                    }
                    if in_one_call.contains(&id) {
                        places.push((id, role, ports, flow));
                        continue;
                    }
                    if waiting.contains(&id) || renamed.contains(&id) {
                        continue;
                    }
                    let is_whole = member.place_holder.is_none();
                    if is_whole && ports.as_ref() == Ok(&member.ports) && flow == member.flow {
                        member.problem = None;
                    }
                    continue;
                }
                // The runner refused it, and is asked again.
            }
            let (mut problem, mut store, mut is_taken) = (None, None, false);
            let ports = ports.unwrap_or_else(|error| {
                problem = Some(error);
                Ports::default()
            });
            let mailbox = Arc::new(Mailbox::default());
            if problem.is_none() {
                let (mut plan, planned) = component_stores::plan(
                    id.clone(),
                    name.clone(),
                    role,
                    ports.clone(),
                    &flow,
                    self.is_logged,
                );
                plan.switched_on = running.switches.is_on(&id);
                match self.without_room.calls([&id], || runner.add(plan)) {
                    Ok(()) => {
                        (store, is_taken) = (planned, true);
                        running.seen.lock_recover().remove(&id);
                    }
                    Err(RunnerError::WaitsForTheStore) => {
                        self.members.remove(&id);
                        continue;
                    }
                    Err(error) => problem = Some(error.to_string()),
                }
                let mut mailboxes = running.mailboxes.lock_recover();
                mailboxes.insert(id.clone(), mailbox.clone());
            }
            let member = Member {
                name,
                ports,
                flow,
                mailbox,
                is_taken,
                store,
                problem,
                has_left: false,
                leaves_later: false,
                desired: None,
                had: None,
                place_holder: None,
            };
            self.members.insert(id, member);
        }

        // The providers are there now.
        for id in names_again {
            let Some((flow, member)) = held.get(&id).zip(self.members.get_mut(&id)) else {
                continue;
            };
            let named = FlowSettings {
                starts_from: flow.starts_from.clone(),
                ..member.flow.clone()
            };
            if let Err(error) = member.names_provider(runner, &id, named) {
                log::debug!("{id} names no bootstrap provider yet: {error}");
            }
        }
        for (id, flow) in names_a_provider {
            if let Some(member) = self.members.get_mut(&id) {
                member.problem = member.names_provider(runner, &id, flow).err();
            }
        }

        // Each comes after its senders, so the old inputs of one are not in the way of another (K6).
        let mut keep_theirs = BTreeSet::new();
        for (id, role, ports, flow) in places {
            let flow = match (renamed.contains(&id), self.members.get(&id)) {
                // It has a provider of that name, or says why not.
                (true, Some(member)) => member.flow.clone(),
                _ => flow,
            };
            let gets = ports.and_then(|ports| {
                let place = (role, ports, flow);
                self.gets_its_place(running, &id, place, (&inputs, &mut returns))
            });
            let Some(member) = self.members.get_mut(&id) else {
                continue;
            };
            match gets {
                // The name of its provider can have been refused.
                Ok(()) if renamed.contains(&id) => {}
                Ok(()) => member.problem = None,
                Err(why) => {
                    member.problem = Some(why);
                    keep_theirs.insert(id);
                }
            }
        }
        if is_logged {
            self.forgets_who_has_no_reader(running);
        }

        // The senders that came back are there too.
        for (old, new) in returns {
            if self.is_of_a_new_port(&new) {
                // The runner would refuse it. It is made when the sender has the port
                // ([`Self::moves`]).
                continue;
            }
            match self.is_back(running, &old, new) {
                Ok(()) | Err(RunnerError::WaitsForTheStore) => {}
                // The object that works goes on without it, and the new one has it.
                Err(error) if waiting.contains(&old.reader) => {
                    log::debug!("{} goes on without the input: {error}", old.reader);
                }
                // Its `stop` has not returned. It is connected after that.
                Err(RunnerError::NotAtRest(_)) => {}
                // It has no connection to the new one, so it is blocked with that.
                Err(error) => log::warn!("{} does not go on: {error}", old.reader),
            }
        }

        let mut waited = mem::take(&mut self.unconnected);
        waited.retain(Unconnected::waits_for_room);
        self.decided.clear();
        for input in inputs {
            let is_made = self.inputs.contains(&input) && !goes_later.contains(&input);
            // The reader gets it when it has its plan, or its other place.
            if is_made || held.contains_key(&input.reader) || keep_theirs.contains(&input.reader) {
                continue;
            }
            // The sender says itself why it has no such port, and that fails nobody else (P4).
            if keep_theirs.contains(&input.sender) && !self.can_be_made(&input) {
                continue;
            }
            if waiting.contains(&input.reader) {
                // An object that has never run can get it still (K2), and goes on with it when the
                // next one cannot be built.
                if self.connects(runner, &input).is_err() {
                    self.waits_for_a_switch(input.reader.clone(), input);
                }
            } else if self.is_of_a_new_port(&input) {
                self.waits_for_a_switch(input.sender.clone(), input);
            } else {
                self.connects_or_says_why(runner, input);
            }
        }
        for id in running.switches.who_waits() {
            let gives = || running.switches.gives_what_waits(&id);
            if self.without_room.calls([&id], gives).is_err() {
                log::debug!("the switch of {id} waits until the store has gone on");
            }
        }
        let still = self.unconnected.iter().filter(|it| it.waits_for_room());
        let still: Vec<_> = still.map(|it| &it.input).collect();
        let waited = waited.into_iter().map(|it| it.input);
        let over = waited.filter(|input| !still.contains(&input));
        self.have_room_now.extend(over);
    }

    /// The components of the desired graph that are place holders, each with what the definition
    /// says of its flow. They have the name of the definition and the reason of now.
    fn holds_places(
        &mut self,
        runner: &Runner,
        desired: &DesiredFlow,
        without: &BTreeMap<ComponentId, String>,
    ) -> BTreeMap<ComponentId, FlowSettings> {
        let mut held = BTreeMap::new();
        for (id, name, flow) in desired.each() {
            let member = self.members.get_mut(id);
            let Some(member) = member.filter(|member| member.is_held()) else {
                continue;
            };
            member.is_renamed(runner, id, name);
            (member.place_holder, member.problem) = match without.get(id) {
                Some(why) => (Some(PlaceHolder::HasNoPlan), Some(why.clone())),
                None => (
                    Some(PlaceHolder::WaitsForTheNextProcess),
                    Some(GOES_ON_LATER.to_owned()),
                ),
            };
            held.insert(id.clone(), flow.clone());
        }
        held
    }

    fn connects_or_says_why(&mut self, runner: &Runner, input: Input) {
        let why = match self.connects(runner, &input) {
            // It is made when the sender has its plan, and that fails nobody (P4).
            Ok(()) | Err(RunnerError::HasNoPlan(_)) => return,
            Err(why) => NotMade::Refused(why.to_string()),
        };
        // An old input of a component that switches can be in the way.
        let in_the_way = self
            .makes_a_cycle(&input.reader, std::slice::from_ref(&input))
            .then(|| self.still_has_an_old_input())
            .flatten();
        let why = in_the_way.map_or(why, NotMade::AfterTheSwitchOf);
        self.unconnected.push(Unconnected { input, why });
    }

    /// Whether one of these inputs of the component closes a cycle with the connections of
    /// now.
    fn makes_a_cycle(&self, id: &ComponentId, inputs: &[Input]) -> bool {
        let mut reached = BTreeSet::from([id]);
        let mut next = vec![id];
        while let Some(sender) = next.pop() {
            let its = self.inputs.iter().filter(|input| input.sender == *sender);
            next.extend(its.map(|its| &its.reader).filter(|it| reached.insert(it)));
        }
        inputs.iter().any(|input| reached.contains(&input.sender))
    }

    /// A component that loses an input with its new object.
    fn still_has_an_old_input(&self) -> Option<ComponentId> {
        let goes = |input: &&Input| {
            let reader = self.members.get(&input.reader);
            let desired = reader.and_then(|reader| reader.desired.as_ref());
            desired.is_some_and(|desired| !desired.inputs.contains(input))
        };
        let input = self.inputs.iter().find(goes)?;
        Some(input.reader.clone())
    }

    /// The runner connects the two, or does it when the store has gone on.
    fn connects(&mut self, runner: &Runner, input: &Input) -> Result<(), RunnerError> {
        let ends = [&input.reader, &input.sender];
        match self.without_room.calls(ends, || runner.connect(input)) {
            Ok(()) => self.inputs.push(input.clone()),
            Err(RunnerError::WaitsForTheStore) => self.unconnected.push(Unconnected {
                input: input.clone(),
                why: NotMade::WaitsForRoom,
            }),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn waits_for_a_switch(&mut self, id: ComponentId, input: Input) {
        let why = NotMade::AfterTheSwitchOf(id);
        self.unconnected.push(Unconnected { input, why });
    }

    /// Whether the sender gets the OUT port of this input only with its new object.
    fn is_of_a_new_port(&self, input: &Input) -> bool {
        let sender = self.members.get(&input.sender);
        sender.is_some_and(|sender| {
            let desired = sender.desired.as_ref();
            let desired = desired.and_then(|desired| desired.ports.as_ref().ok());
            !has_out_port(&sender.ports, &input.out_port)
                && desired.is_some_and(|ports| has_out_port(ports, &input.out_port))
        })
    }

    /// The runner looks at another place for the component. While the rest of another call of it
    /// waits for the store it cannot say anything, and that is no refusal (L2).
    fn prepares(
        &mut self,
        running: &Running,
        plan: ComponentPlan,
        inputs: Vec<Input>,
    ) -> GraphResult<Prepared> {
        let id = plan.id.clone();
        let prepares = || running.runner.prepares(plan, inputs);
        let prepared = self.without_room.calls([&id], prepares);
        prepared.map_err(|error| match error {
            RunnerError::WaitsForTheStore => GraphError::OperationInProgress,
            error => has_no_place(&id, error.into()),
        })
    }

    /// The runner has the component with the place of its new object. The readers of an OUT
    /// port that went have lost that connection there (P7), and the connections that waited
    /// for this can be made.
    fn moves(&mut self, running: &Running, moved: Moved) {
        let Moved { id, place, had } = moved;
        self.has_its_place(&id, &place.prepared, &place.flow);
        if let Some(member) = self.members.get_mut(&id) {
            member.store.clone_from(&place.store);
            member.had = Some(had);
            // A definition that came meanwhile waits for the next object.
            let is_its = |desired: &mut Desired| place.is_the_one_of(desired);
            member.desired.take_if(is_its);
        }
        self.forgets_who_has_no_reader(running);
        let is_over = |it: &mut Unconnected| it.comes_after() == Some(&id);
        let waited: Vec<_> = self.unconnected.extract_if(.., is_over).collect();
        for Unconnected { input, .. } in waited {
            if !self.inputs.contains(&input) {
                let still_waits = self.members.get(&id).is_some_and(|it| it.desired.is_some());
                if still_waits && (input.reader == id || self.is_of_a_new_port(&input)) {
                    self.waits_for_a_switch(id.clone(), input);
                    continue;
                }
                let old = self.of_a_sender_that_left(&input);
                let is_back =
                    old.is_some_and(|old| self.is_back(running, &old, input.clone()).is_ok());
                if !is_back {
                    self.connects_or_says_why(&running.runner, input.clone());
                }
            }
            self.decided.push(input);
        }
    }

    /// The runner has the component with this plan and these inputs. The readers of an OUT port
    /// that went have lost that connection there (P7).
    fn has_its_place(&mut self, id: &ComponentId, prepared: &Prepared, flow: &FlowSettings) {
        let ports = &prepared.plan().ports;
        let lost = |input: &Input| input.sender == *id && !has_out_port(ports, &input.out_port);
        for input in self.inputs.iter().filter(|input| lost(input)) {
            if let Some(reader) = self.members.get(&input.reader) {
                // It gave up what it held, so it can get other connections.
                reader.mailbox.has_run.store(false, Ordering::Release);
            }
        }
        self.inputs
            .retain(|input| input.reader != *id && !lost(input));
        self.inputs.extend(prepared.inputs().iter().cloned());
        if let Some(member) = self.members.get_mut(id) {
            member.ports.clone_from(ports);
            member.flow = flow.clone();
            member.problem = None;
        }
    }

    /// Another reader can still have what a component had sent that has left (G5).
    fn forgets_who_has_no_reader(&mut self, running: &Running) {
        let left = self.members.iter().filter(|(left, member)| {
            member.has_left && !self.inputs.iter().any(|input| input.sender == **left)
        });
        for left in left.map(|(id, _)| id.clone()).collect::<Vec<_>>() {
            let gone = self.without_room.calls([&left], || running.forgets(&left));
            if gone.is_ok() {
                self.members.remove(&left);
            }
        }
    }

    /// The components of a logged graph whose place changes only in one call
    /// ([`Self::gets_its_place`]): those with other ports or another flow, and all that would lose
    /// something with other inputs (K2). One that has an object is not among them: its next object
    /// brings the place. While its removal waits for a clean-up it has no connection in the desired
    /// graph, and it keeps its place, because it can still come back (P13).
    fn in_one_call(
        &self,
        runner: &Runner,
        wanted: &[Wanted],
        (with_objects, renamed): (&BTreeMap<ComponentId, bool>, &BTreeSet<ComponentId>),
    ) -> BTreeSet<ComponentId> {
        if !self.is_logged {
            return BTreeSet::new();
        }
        let gets_one = |(id, _, _, ports, flow): &&Wanted| {
            let member = self.members.get(id);
            let member = member.filter(|_| !with_objects.contains_key(id));
            let member = member.filter(|member| member.is_taken && !member.has_left);
            member.is_some_and(|member| {
                ports.as_ref() != Ok(&member.ports)
                    || *flow != member.flow && !renamed.contains(id)
                    || self.has_run(runner, id)
            })
        };
        let gets = wanted.iter().filter(gets_one);
        gets.map(|(id, ..)| id.clone()).collect()
    }

    /// The component has no object, and gets the place that it has in the desired graph, when that
    /// is another one than it has. Its data is erased with the change of the place, as in a memory
    /// graph, and its next object begins. `returns` are the inputs whose sender is only back
    /// ([`Self::returns`]): a component that gets another place has them with that.
    ///
    /// An input that cannot be made with it ([`Self::can_be_made`]) comes after it or later, as every
    /// connection does.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner: the component keeps the place that it has.
    fn gets_its_place(
        &mut self,
        running: &Running,
        id: &ComponentId,
        (role, ports, flow): (Role, Ports, FlowSettings),
        (inputs, returns): (&[Input], &mut Vec<(Input, Input)>),
    ) -> Result<(), String> {
        let Some(member) = self.members.get(id) else {
            return Ok(());
        };
        let wanted = inputs.iter().filter(|input| input.reader == *id);
        let now = |had: &Input| {
            let back = returns.iter().find(|(old, _)| old == had);
            back.map_or_else(|| had.clone(), |(_, new)| new.clone())
        };
        let had = self.inputs.iter().filter(|input| input.reader == *id);
        let had = had.filter(|input| !self.waits_for_its_sender(input));
        let had: Vec<_> = had.map(now).collect();
        let is_new = |input: &Input| !had.contains(input) && self.can_be_made(input);
        let has_other_inputs =
            had.iter().any(|input| !inputs.contains(input)) || wanted.clone().any(is_new);
        if ports == member.ports && flow == member.flow && !has_other_inputs {
            return Ok(());
        }
        let its = wanted.filter(|input| self.can_be_made(input));
        let its: Vec<_> = its.cloned().collect();
        returns.retain(|(old, _)| old.reader != *id);
        let name = member.name.clone();
        let (plan, _) = component_stores::plan(id.clone(), name, role, ports, &flow, true);
        // A sender that is new can wait for room itself.
        let ends: Vec<_> = its.iter().map(|input| input.sender.clone()).collect();
        let place = self.without_room.calls(ends.iter().chain([id]), || {
            let prepared = running.runner.prepares(plan, its)?;
            running.runner.gets_its_place(&prepared)?;
            Ok(prepared)
        });
        match place {
            Ok(prepared) => self.has_its_place(id, &prepared, &flow),
            Err(RunnerError::WaitsForTheStore) => {}
            Err(error) => return Err(error.to_string()),
        }
        Ok(())
    }

    /// Whether the runner can have this input in one call with the rest of a place, now or as soon as
    /// the store has room. It cannot while the sender gets the port only with its own new object, or
    /// while an old input of another component makes a cycle with it (K6). One whose sender has no
    /// plan is asked for by itself: the runner can refuse it, and that fails nobody (P4).
    fn can_be_made(&self, input: &Input) -> bool {
        let sender = self.members.get(&input.sender);
        let has_the_port = sender.is_some_and(|sender| {
            sender.is_taken
                && !sender.has_left
                && sender.place_holder.is_none()
                && has_out_port(&sender.ports, &input.out_port)
        });
        self.without_room.0.contains(&input.sender)
            || has_the_port && !self.makes_a_cycle(&input.reader, std::slice::from_ref(input))
    }

    /// The sender of the input `old` has left, and that of `new` came in its place: the reader has
    /// its input again, with the object that it has (P5).
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner, or that the store has no room. The reader keeps the input
    /// `old` then.
    fn is_back(&mut self, running: &Running, old: &Input, new: Input) -> Result<(), RunnerError> {
        let ends = [&new.reader, &new.sender];
        let back = || running.runner.sender_is_back(old, &new);
        self.without_room.calls(ends, back)?;
        self.inputs.retain(|input| input != old);
        let left = &old.sender;
        let gone = self.without_room.calls([left], || running.forgets(left));
        if gone.is_ok() {
            self.members.remove(left);
        }
        self.inputs.push(new);
        Ok(())
    }

    /// The input that the flow has still at the IN port of `new`, from a sender that has left.
    fn of_a_sender_that_left(&self, new: &Input) -> Option<Input> {
        let mut inputs = self.inputs.iter();
        let old = inputs.find(|old| {
            let sender = self.members.get(&old.sender);
            old.reader == new.reader
                && old.in_port == new.in_port
                && sender.is_some_and(|sender| sender.has_left)
        });
        old.cloned()
    }

    /// Whether the reader of this input waits for its sender, or for that OUT port of it.
    fn waits_for_its_sender(&self, input: &Input) -> bool {
        let awaited = self.awaited.get(&input.reader);
        let of_its = awaited.zip(self.members.get(&input.sender));
        of_its.is_some_and(|(awaited, sender)| {
            let mut awaited = awaited.iter();
            awaited.any(|it| it.is(&sender.name, Some(&input.out_port)))
        })
    }

    /// Whether the component has run with the data that it has, and loses that with other inputs
    /// (K2). In a logged graph it can have run in an earlier process, so the runner says it there.
    /// A place holder gets other inputs with its plan.
    fn has_run(&self, runner: &Runner, id: &ComponentId) -> bool {
        let member = self.members.get(id);
        member.is_some_and(|member| match self.is_logged {
            true => {
                member.place_holder.is_none() && runner.has_something_of(id).unwrap_or_default()
            }
            false => member.mailbox.has_run.load(Ordering::Acquire),
        })
    }

    /// What the new object of the component needs of the flow. None when it takes the place
    /// of the one that works as that is. It has the inputs of a producer that is absent and
    /// still named, and is at rest until that is back (P5, K2).
    fn asks_for(&self, id: &ComponentId) -> Option<(&Member, &Desired)> {
        let member = self.members.get(id)?;
        let desired = member.desired.as_ref()?;
        let its = self.inputs.iter().filter(|input| input.reader == *id);
        let its = its.filter(|input| !self.waits_for_its_sender(input));
        let is_the_same = desired.ports.as_ref() == Ok(&member.ports)
            && desired.flow == member.flow
            && are_the_same(its, &desired.inputs);
        (!is_the_same).then_some((member, desired))
    }

    /// The inputs whose sender is in the graph again as another component, each with the one
    /// that it becomes (P5). In a memory graph the plan of the change has disposed the object of
    /// every reader that gets other inputs of its own (K2), so what differs for one that has run is
    /// this. In a logged graph one without an object has run too.
    fn returns(
        &self,
        runner: &Runner,
        inputs: &[Input],
        goes: &BTreeSet<ComponentId>,
        (wanted, waiting): (&[Wanted], &BTreeSet<ComponentId>),
    ) -> Vec<(Input, Input)> {
        let has_run = |id: &ComponentId| !goes.contains(id) && self.has_run(runner, id);
        let olds = self.inputs.iter();
        let olds = olds.filter(|old| {
            goes.contains(&old.sender) && !inputs.contains(old) && has_run(&old.reader)
        });
        let becomes = |old: &Input| {
            let mut news = inputs.iter();
            let new = news.find(|new| new.reader == old.reader && new.in_port == old.in_port)?;
            // One that switches can get other inputs with its new object.
            let is_the_same = || {
                let sender = self.members.get(&old.sender);
                let mut wanted = wanted.iter();
                let back = wanted.find(|(id, ..)| *id == new.sender);
                sender
                    .zip(back)
                    .is_some_and(|(sender, (_, name, _, ports, _))| {
                        old.out_port == new.out_port
                            && sender.name == *name
                            && ports.as_ref() == Ok(&sender.ports)
                    })
            };
            let gets_no_others = !self.is_logged && !waiting.contains(&old.reader);
            (gets_no_others || is_the_same()).then(|| (old.clone(), new.clone()))
        };
        olds.filter_map(becomes).collect()
    }

    /// A component that has left, and that a reader still names, is in the graph again under
    /// the same id: it gets a new object in its old place (G5, B6), with its switch as the user
    /// left it (G3).
    fn has_again(&mut self, wanted: &[Wanted]) {
        for (id, _, _, ports, flow) in wanted {
            let Some(member) = self.members.get_mut(id) else {
                continue;
            };
            let same = ports.as_ref() == Ok(&member.ports) && *flow == member.flow;
            // Nothing is left of a place holder that was removed.
            let is_whole = member.is_taken && member.place_holder.is_none();
            if member.has_left && same && is_whole {
                member.has_left = false;
            }
        }
    }

    /// The members that only get another bootstrap provider, or lose the one that they
    /// name, and whose object stays (T2, B3, P5). They stay, and so do their readers. None of them
    /// names a provider after this, so the providers can go and come.
    fn unnames_providers(
        &mut self,
        runner: &Runner,
        wanted: &[Wanted],
        held: &BTreeMap<ComponentId, FlowSettings>,
        waiting: &BTreeSet<ComponentId>,
    ) -> BTreeSet<ComponentId> {
        let mut renamed = BTreeSet::new();
        for (id, _, _, ports, flow) in wanted {
            let Some(member) = self.members.get(id) else {
                continue;
            };
            if ports.as_ref() != Ok(&member.ports) || !member.only_renames_provider(flow) {
                continue;
            }
            let named = provider_of(&member.flow);
            let provider_stays = named.is_none_or(|it| self.stays(it, wanted, held));
            if (*flow == member.flow || waiting.contains(id)) && provider_stays {
                continue;
            }
            let Some(member) = self.members.get_mut(id) else {
                continue;
            };
            let waits = FlowSettings {
                starts_from: StartsFrom::Provider(None),
                ..flow.clone()
            };
            match member.names_provider(runner, id, waits) {
                Ok(()) => drop(renamed.insert(id.clone())),
                // It goes and comes again, as for any other change.
                Err(error) => log::debug!("{id} keeps its bootstrap provider: {error}"),
            }
        }
        renamed
    }

    /// Whether the component stays in the runner.
    fn stays(
        &self,
        id: &ComponentId,
        wanted: &[Wanted],
        held: &BTreeMap<ComponentId, FlowSettings>,
    ) -> bool {
        let mut wanted = wanted.iter();
        let wanted = wanted.find(|(wanted, ..)| wanted == id);
        let stays = wanted
            .zip(self.members.get(id))
            .is_some_and(|((.., ports, flow), member)| {
                let has_its_place = ports.as_ref() == Ok(&member.ports) && *flow == member.flow;
                !member.has_left && (self.is_logged && member.is_taken || has_its_place)
            });
        stays || held.contains_key(id)
    }

    /// The same for the place holders: none of them names a provider that goes or that the
    /// definition does not name for it any more. Returns those that name the one of the
    /// definition when it is there.
    fn unnames_providers_of_place_holders(
        &mut self,
        runner: &Runner,
        wanted: &[Wanted],
        held: &BTreeMap<ComponentId, FlowSettings>,
    ) -> Vec<ComponentId> {
        let mut names_again = Vec::new();
        for (id, flow) in held {
            let Some(member) = self.members.get(id) else {
                continue;
            };
            if !matches!(member.flow.starts_from, StartsFrom::Provider(_)) {
                continue;
            }
            let named = provider_of(&member.flow);
            // The log can lack the provider, and then the runner has only its name.
            let goes = named
                .is_some_and(|it| self.members.contains_key(it) && !self.stays(it, wanted, held));
            if named == provider_of(flow) && !goes {
                continue;
            }
            let none = FlowSettings {
                starts_from: StartsFrom::Provider(None),
                ..member.flow.clone()
            };
            if let Some(member) = self.members.get_mut(id) {
                if let Err(error) = member.names_provider(runner, id, none) {
                    log::debug!("{id} keeps its bootstrap provider: {error}");
                }
            }
            if provider_of(flow).is_some() {
                names_again.push(id.clone());
            }
        }
        names_again
    }
}

impl DataFlow {
    /// The place of a new object with the desired settings of the component, checked by the
    /// runner, or None for the place that the component has. `had` is what an object that comes
    /// back had before.
    ///
    /// # Errors
    ///
    /// Returns why the component cannot have that place, and [`GraphError::OperationInProgress`]
    /// while nobody knows that yet: it is asked again when the store has gone on. Nothing changes.
    pub(super) fn new_place(
        &self,
        id: &ComponentId,
        had: Option<OldPlace>,
    ) -> GraphResult<Option<Arc<NewPlace>>> {
        let mut places = self.places();
        let asks = places.asks_for(id);
        let Some(((member, desired), running)) = asks.zip(self.running.as_ref()) else {
            return Ok(None);
        };
        let ports = desired.ports.clone();
        let ports = ports.map_err(|error| has_no_place(id, anyhow::anyhow!(error)))?;
        let (name, flow) = (member.name.clone(), desired.flow.clone());
        let (role, inputs) = (desired.role, desired.inputs.clone());
        let is_logged = places.is_logged;
        let (mut plan, mut store) =
            component_stores::plan(id.clone(), name, role, ports, &flow, is_logged);
        if let Some(had) = had {
            (plan.index, store) = (had.index, had.store);
        }
        let prepared = places.prepares(running, plan, inputs)?;
        Ok(Some(Arc::new(NewPlace {
            prepared,
            flow,
            store,
        })))
    }

    /// Whether the runner refuses the place that an open change gives the component. It is a
    /// look and no more: the component gets the place at the apply. A place that names what
    /// the change brings too, or that turns the connections round, can only be looked at then.
    ///
    /// # Errors
    ///
    /// As [`Self::new_place`].
    pub(super) fn checks_place(
        &self,
        id: &ComponentId,
        (role, ports, flow): (Role, Ports, &FlowSettings),
        edges: &[DesiredRelationship],
    ) -> GraphResult<()> {
        let mut places = self.places();
        // One that has left is still there for its readers (G5), and this one comes as a new one.
        let member = places.members.get(id).filter(|member| !member.has_left);
        let (Some(member), Some(running)) = (member, &self.running) else {
            return Ok(());
        };
        let inputs = edges.iter().map(|edge| input_of(&edge.definition));
        let inputs: Vec<_> = inputs.filter(|input| input.reader == *id).collect();
        let had: Vec<_> = places.inputs.iter().filter(|it| it.reader == *id).collect();
        if ports == member.ports && *flow == member.flow && are_the_same(had, &inputs) {
            return Ok(());
        }
        let is_there = |input: &Input| {
            let sender = places.members.get(&input.sender);
            sender.is_some_and(|it| !it.has_left && has_out_port(&it.ports, &input.out_port))
        };
        let names_one_that_comes = match &flow.starts_from {
            StartsFrom::Provider(Some(provider)) => !places.members.contains_key(provider),
            _ => false,
        };
        if names_one_that_comes || !inputs.iter().all(is_there) || places.makes_a_cycle(id, &inputs)
        {
            return Ok(());
        }
        let name = member.name.clone();
        let is_logged = places.is_logged;
        let (plan, _) = component_stores::plan(id.clone(), name, role, ports, flow, is_logged);
        places.prepares(running, plan, inputs).map(drop)
    }

    /// The graph's side for an object that gets its place later, when its component has these
    /// ports.
    pub(super) fn later_side(&self, id: &ComponentId, role: Role, ports: Ports) -> Arc<LaterSide> {
        let running = self.running.as_ref().map(Arc::downgrade);
        let now = Box::new(move || {
            let running = running.as_ref().and_then(Weak::upgrade);
            running.map_or_else(Default::default, |running| running.runner.graph_time())
        });
        let is_logged = self.places().is_logged;
        let flow = FlowSettings::default();
        // It has an index store when the plan of its place has one.
        let (plan, _) =
            component_stores::plan(id.clone(), String::new(), role, ports, &flow, is_logged);
        let index = LaterIndex::new(&plan.ports, is_logged || plan.index.is_some());
        LaterSide::new(now, index)
    }

    /// Whether an object that was built for `place` still has the place that the desired
    /// graph gives the component.
    pub(super) fn is_desired(&self, id: &ComponentId, place: Option<&NewPlace>) -> bool {
        let places = self.places();
        match (places.asks_for(id), place) {
            (None, None) => true,
            (Some((_, desired)), Some(place)) => place.is_the_one_of(desired),
            _ => false,
        }
    }

    /// The component has its new object, and that has its place. Returns whether a definition
    /// came meanwhile that gives it another place still.
    pub(super) fn has_switched(&self, id: &ComponentId) -> bool {
        let mut places = self.places();
        let is_to_move = places.asks_for(id).is_some();
        if let Some(member) = places.members.get_mut(id).filter(|_| !is_to_move) {
            member.desired = None;
        }
        is_to_move
    }

    /// What the component had before its last exchange, for who keeps the old object. It is
    /// given once, and None when the two objects had the same place.
    pub(super) fn old_place(&self, id: &ComponentId) -> Option<OldPlace> {
        self.places().members.get_mut(id)?.had.take()
    }

    /// The readers of the OUT ports that the component loses with its new object. They have to
    /// be at rest for the exchange (P7).
    pub(super) fn readers_that_lose_a_port_of(&self, id: &ComponentId) -> BTreeSet<ComponentId> {
        let places = self.places();
        let member = places.members.get(id);
        let desired = member.and_then(|member| member.desired.as_ref());
        let Some(ports) = desired.and_then(|desired| desired.ports.as_ref().ok()) else {
            return BTreeSet::new();
        };
        let its = places.inputs.iter().filter(|input| input.sender == *id);
        let lost = its.filter(|input| !has_out_port(ports, &input.out_port));
        lost.map(|input| input.reader.clone()).collect()
    }

    /// The senders whose new objects bring a port that the new object of the component reads.
    pub(super) fn waits_for_a_port_of(&self, id: &ComponentId) -> BTreeSet<ComponentId> {
        let places = self.places();
        let desired = places.members.get(id).and_then(|it| it.desired.as_ref());
        let inputs = desired.into_iter().flat_map(|desired| &desired.inputs);
        let waits = inputs.filter(|input| places.is_of_a_new_port(input));
        waits.map(|input| input.sender.clone()).collect()
    }

    /// Whether the inputs of its new object make a cycle with the connections of now. An old
    /// input of another component that switches goes first then.
    pub(super) fn makes_a_cycle(&self, id: &ComponentId) -> bool {
        let places = self.places();
        let desired = places.members.get(id).and_then(|it| it.desired.as_ref());
        desired.is_some_and(|desired| places.makes_a_cycle(id, &desired.inputs))
    }

    /// The component whose switch this connection waits for.
    pub(super) fn waits_for_the_switch_of(&self, edge: &EdgeDefinition) -> Option<ComponentId> {
        let input = input_of(edge);
        let places = self.places();
        let mut unconnected = places.unconnected.iter();
        let waits = unconnected.find(|it| it.input == input)?;
        waits.comes_after().cloned()
    }

    /// Those of `edges` whose wait for a switch is over since the last call: each is made, or
    /// [`Self::connected`] says why not.
    pub(super) fn decided<'a>(
        &self,
        edges: impl IntoIterator<Item = &'a DesiredRelationship>,
    ) -> Vec<&'a DesiredRelationship> {
        those_of(&mem::take(&mut self.places().decided), edges)
    }

    /// The same for those that waited for the store (L2).
    pub(super) fn have_room_now<'a>(
        &self,
        edges: impl IntoIterator<Item = &'a DesiredRelationship>,
    ) -> Vec<&'a DesiredRelationship> {
        those_of(&mem::take(&mut self.places().have_room_now), edges)
    }

    /// Whether the flow has this connection now.
    pub(super) fn has_input(&self, edge: &EdgeDefinition) -> bool {
        self.places().inputs.contains(&input_of(edge))
    }

    /// Whether this connection is one that its reader had, whose sender has left the graph
    /// or `leaves` it now, and is there again with the same name and the same ports.
    pub(super) fn comes_back(
        &self,
        edge: &EdgeDefinition,
        name: &str,
        ports: &Ports,
        leaves: impl Fn(&ComponentId) -> bool,
    ) -> bool {
        let is_its = |old: &&Input| {
            old.reader == edge.to.component
                && *old.in_port == *edge.to.port.as_str()
                && *old.out_port == *edge.from.port.as_str()
        };
        let places = self.places();
        let old = places.inputs.iter().find(is_its);
        let old = old.and_then(|old| places.members.get(&old.sender).zip(Some(&old.sender)));
        old.is_some_and(|(sender, id)| {
            (sender.has_left || leaves(id)) && sender.name == name && sender.ports == *ports
        })
    }

    /// Whether a change takes a sender out of the inputs of the component that was away before it.
    /// `names_it` says whether the new definition still waits for this OUT port of a sender of this
    /// name, and at these `in_ports` it has one again.
    pub(super) fn drops_an_absent_sender(
        &self,
        id: &ComponentId,
        names_it: impl Fn(&str, &str) -> bool,
        in_ports: &BTreeSet<&str>,
    ) -> bool {
        let places = self.places();
        let its = places.inputs.iter().filter(|input| input.reader == *id);
        let mut away = its.filter(|input| places.waits_for_its_sender(input));
        away.any(|input| {
            let sender = places.members.get(&input.sender);
            let is_named = sender.is_some_and(|sender| names_it(&sender.name, &input.out_port));
            !is_named && !in_ports.contains(&*input.in_port)
        })
    }

    /// Whether the new settings of the flow of a component change nothing but which
    /// bootstrap provider it names, before it has run with the data that it has. Its readers do
    /// not see that.
    pub(super) fn only_renames_provider(&self, id: &ComponentId, flow: &FlowSettings) -> bool {
        let has_run = self.has_run(id);
        let places = self.places();
        let member = places.members.get(id);
        member.is_some_and(|member| !has_run && member.only_renames_provider(flow))
    }

    /// Whether the data of a connection flows, or flows when its sender has a plan. A sender
    /// without one, for whatever reason, says itself why, and that is no failure of its reader
    /// (P4). It is false for a connection that the flow makes later by itself: after a switch, or
    /// when the store has gone on.
    ///
    /// # Errors
    ///
    /// Returns an error for a connection that the runner refuses, and for a reader that is not
    /// in the data flow while its sender is.
    pub(super) fn connected(&self, edge: &DesiredRelationship) -> GraphResult<bool> {
        let (from, to) = (
            &edge.definition.from.component,
            &edge.definition.to.component,
        );
        let refused = |reason: String| {
            Err(GraphError::ConnectionRefused {
                component: to.clone(),
                reason,
            })
        };
        let places = self.places();
        let input = input_of(&edge.definition);
        let mut unconnected = places.unconnected.iter();
        let why = unconnected.find(|other| other.input == input);
        let why = why.map(|other| &other.why);
        let sender = places.members.get(from);
        match (
            sender.is_some_and(|sender| sender.is_taken),
            places.members.contains_key(to),
            why,
        ) {
            (_, _, Some(NotMade::WaitsForRoom)) => Ok(false),
            (false, ..) => Ok(true),
            (true, false, _) => refused(format!("{to} is not in the data flow")),
            (true, true, None) => Ok(true),
            (true, true, Some(NotMade::AfterTheSwitchOf(_))) => Ok(false),
            (true, true, Some(NotMade::Refused(why))) => refused(why.clone()),
        }
    }

    /// Whether a component without an object stays in the flow when it gets another place
    /// ([`Places::follow`]), so that its readers keep their connections to it.
    pub(super) fn keeps_who_gets_another_place(&self) -> bool {
        self.places().is_logged
    }

    /// Whether the component has a place in the data flow.
    pub(super) fn has(&self, id: &ComponentId) -> bool {
        self.places().members.contains_key(id)
    }

    /// Whether the runner is still to be called for the component, when the store has gone on (L2).
    /// It does not start before that: it would go on reading an input that the graph has no more.
    pub(super) fn has_no_room(&self, id: &ComponentId) -> bool {
        self.store_has_failed() || self.places().without_room.0.contains(id)
    }

    /// Whether the graph is to begin anew, because the store of its log has failed (L4).
    pub(super) fn store_has_failed(&self) -> bool {
        let running = self.running.as_ref().filter(|_| self.log.is_some());
        running.is_some_and(|running| running.why_its_store_failed().is_some())
    }

    /// Whether other connections of the component need a new object: it has run with the data
    /// that it has (K2, choice 27).
    pub(super) fn has_run(&self, id: &ComponentId) -> bool {
        let running = self.running.as_ref();
        running.is_some_and(|running| self.places().has_run(&running.runner, id))
    }

    /// The components that are published as Running and that the runner was not told of
    /// yet, and those for which a call of the runner waits until the store has gone on (L2), also
    /// one that has left the graph. The flow follows the states in a step of the graph's own, so
    /// the graph is Changing while there is one (P12, LG1): a reader that starts empty has no
    /// position before it, and gets nothing that is pushed before it (B1).
    pub(in crate::graph::engine) fn behind(
        &self,
        observed: &ObservedGraph,
    ) -> im::OrdSet<ComponentId> {
        let places = self.places();
        let behind = places.members.iter().filter(|(id, member)| {
            let observed = observed.components.get(*id);
            observed.is_some_and(|it| it.lifecycle == ComponentLifecycle::Running)
                && !member.mailbox.works.load(Ordering::Acquire)
        });
        let behind = behind.map(|(id, _)| id);
        behind.chain(&places.without_room.0).cloned().collect()
    }

    /// P5: the removal of these components has begun. Once one of them works no more, no reader
    /// waits for it (S1, G5). A component that is not in the flow has no reader there.
    pub(super) fn begin_to_leave<'a>(&self, ids: impl IntoIterator<Item = &'a ComponentId>) {
        let Some(running) = &self.running else {
            return;
        };
        for id in ids {
            let _ = running.runner.begins_to_leave(id);
        }
    }

    /// The component stays in the graph after all.
    pub(super) fn stays(&self, id: &ComponentId) {
        if let Some(running) = &self.running {
            let _ = running.runner.stays(id);
        }
    }

    /// S7: the runner hears of each component that is Failed now and was not, or the other way
    /// round. It knows only the failures of the work, and not what ends a failure.
    pub(in crate::graph::engine) fn tells_who_is_failed(&self, now: &Components) {
        let Some(running) = &self.running else {
            return;
        };
        let before = mem::replace(&mut *running.seen.lock_recover(), now.clone());
        for change in before.diff(now) {
            let (id, was_failed, is_failed) = match change {
                DiffItem::Add(id, new) => (id, false, new.has_failed()),
                DiffItem::Update { old, new } => (new.0, old.1.has_failed(), new.1.has_failed()),
                DiffItem::Remove(..) => continue,
            };
            if was_failed != is_failed {
                // One whose ports nobody can read is not in the flow.
                let _ = running.runner.is_failed(id, is_failed);
            }
        }
    }

    pub(in crate::graph::engine) fn view(&self) -> FlowView {
        FlowView {
            running: self
                .running
                .as_ref()
                .map(Arc::downgrade)
                .unwrap_or_default(),
            switches: self.switches.clone(),
        }
    }

    /// What the runner told of its readers since the last call: the slow ones, and those that
    /// lost their place without work.
    pub(super) fn told(&self) -> Vec<Event> {
        let told = self.running.as_ref();
        told.map_or_else(Vec::new, |running| {
            std::mem::take(&mut *running.told.lock_recover())
        })
    }

    /// The link of a component; `None` for one that has no place in the data flow.
    pub(super) fn link(&self, id: &ComponentId) -> Option<Link> {
        let places = self.places();
        let member = places.members.get(id)?;
        Some(Link {
            running: self.running.clone()?,
            id: id.clone(),
            mailbox: member.mailbox.clone(),
            store: member.store.clone(),
            problem: member.problem.clone(),
            is_logged: places.is_logged,
            is_in_memory: self.in_memory.contains(id),
            changes: self.changes.clone(),
        })
    }

    /// Ends the runner and keeps the data. When it returns, nothing works any more,
    /// nothing is written to a store, and the task that reads the events has ended. The log of
    /// a logged graph is closed then too, so its store can be released (P6). It can be called
    /// again, also after a call that was cancelled.
    pub(in crate::graph::engine) async fn close(&mut self) {
        if let Some(running) = &self.running {
            running.ends().await;
        }
        if let Some(counters) = &self.counters {
            counters.ends();
        }
        self.closes_the_log().await;
    }
}

/// S3, G9: a component was too slow for these inputs.
#[derive(Debug)]
struct LostPlace(Vec<LostInput>);

impl fmt::Display for LostPlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        Failure::LostItsPlace(self.0.clone()).fmt(formatter)
    }
}

impl std::error::Error for LostPlace {}

/// The inputs that a component was too slow for, when that is its failure.
pub(crate) fn lost_inputs(failure: &GraphError) -> Option<&[LostInput]> {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(failure);
    while let Some(error) = next {
        if let Some(LostPlace(inputs)) = error.downcast_ref() {
            return Some(inputs);
        }
        if let Some(RunnerError::InError { inputs, .. }) = error.downcast_ref() {
            return Some(inputs);
        }
        next = error.source();
    }
    None
}

/// The data flow, for a host that looks at a component or sets its switch. It keeps
/// nothing alive.
#[derive(Clone, Default)]
pub(crate) struct FlowView {
    running: Weak<Running>,
    switches: Arc<Switches>,
}

impl FlowView {
    /// The instance begins with the switches of these components off (A13). It says so before the
    /// graph has its first component.
    pub(crate) fn begins_with(&self, switched_off: BTreeSet<ComponentId>) {
        self.switches.begins_with(switched_off);
    }

    /// F2, G3: the user sets the switch, in any state of the component. It has its effect when the
    /// component runs.
    pub(crate) fn command(&self, id: &ComponentId, command: Command) {
        let waits = self.switches.command(id, command).is_err();
        let Some(running) = self.running.upgrade() else {
            return;
        };
        // What the component does changes with it.
        running.changes.notify();
        if waits {
            // The controller looks at the line only between two changes. It ends with the runner.
            let id = id.clone();
            tokio::spawn(async move {
                while running.switches.gives_what_waits(&id).is_err() {
                    running.has_room().await;
                }
                running.changes.notify();
            });
        }
    }

    /// G3: the switch as the user set it, also of a component that is not in the flow.
    pub(crate) fn is_switched_on(&self, id: &ComponentId) -> bool {
        self.switches.is_on(id)
    }

    /// F2: a drain that the user asked for has not ended. It can have still to begin: after a
    /// commit, or when the store has gone on (L2).
    pub(crate) fn drains(&self, id: &ComponentId) -> bool {
        let is_put_off = |flow: &ComponentFlow| {
            let mut last_first = flow.put_off.iter().rev();
            let last = last_first.find(|call| matches!(call, PutOffCall::Command(_)));
            last == Some(&PutOffCall::Command(Command::Drain))
        };
        let flow = self.flow_of(id);
        flow.is_some_and(|flow| flow.switch == Switch::Draining || is_put_off(&flow))
            || self.switches.waits_to_drain(id)
    }

    /// The components whose switch is off.
    pub(crate) fn switched_off(&self) -> BTreeSet<ComponentId> {
        self.switches.off()
    }

    /// Whether the component has data to lose: it has run since it last began with none. In a
    /// logged graph that can have been in an earlier process, and the runner says it.
    pub(crate) fn has_data(&self, id: &ComponentId) -> bool {
        let Some(running) = self.running.upgrade() else {
            return false;
        };
        if running.runner.line().is_ok_and(|line| line.is_some()) {
            return running.runner.has_something_of(id).unwrap_or_default();
        }
        let mailbox = running.mailboxes.lock_recover().get(id).cloned();
        mailbox.is_some_and(|mailbox| mailbox.has_run.load(Ordering::Acquire))
    }

    /// S7: what the component does; None for one that is not in the flow.
    pub(crate) fn flow_of(&self, id: &ComponentId) -> Option<ComponentFlow> {
        let mut flow = self.running.upgrade()?.runner.flow_of(id).ok()?;
        flow.switched_on = self.switches.is_on(id);
        Some(flow)
    }

    /// G7, G10: the senders without an object that the component waits for before it takes its
    /// place. Empty for one that does not run, has failed or has its switch off.
    pub(crate) fn waits_for_the_object_of(&self, id: &ComponentId) -> Vec<ComponentId> {
        let flow = self.flow_of(id);
        let waits = flow.filter(|flow| matches!(flow.doing, Doing::Starts | Doing::Loads));
        waits.map_or_else(Vec::new, |flow| flow.senders_without_an_object)
    }

    /// Waits until the runner has no work ([`Runner::idle`]) and what it said is in the
    /// mailboxes. It returns the count of its events, which is 0 without a runner.
    pub(crate) async fn idle(&self) -> Result<u64, RunnerError> {
        let Some(running) = self.running.upgrade() else {
            return Ok(0);
        };
        let told = running.runner.idle().await?;
        let mut delivered = running.delivered.clone();
        let read = delivered.wait_for(|events| *events >= told).await;
        read.map_err(|_| RunnerError::Closed)?;
        Ok(told)
    }

    /// The runner was told that the component is Running, and has not refused it: a start has
    /// come to that. It knows of a lost place before the graph fails the component for it (G9).
    /// A component without a place in the flow has nothing to be told.
    pub(crate) fn works(&self, id: &ComponentId) -> bool {
        let Some(running) = self.running.upgrade() else {
            return true;
        };
        let mailbox = running.mailboxes.lock_recover().get(id).cloned();
        mailbox.is_none_or(|mailbox| {
            mailbox.works.load(Ordering::Acquire)
                && self
                    .flow_of(id)
                    .is_none_or(|flow| flow.doing != Doing::Failed)
        })
    }

    /// Each component that is published as Running works, so the graph has nothing to
    /// publish that the runner knows already.
    pub(crate) fn has_followed(&self, observed: &ObservedGraph) -> bool {
        let Some(running) = self.running.upgrade() else {
            return true;
        };
        let mailboxes = running.mailboxes.lock_recover();
        let followed = mailboxes.iter().all(|(id, mailbox)| {
            let component = observed.components.get(id);
            let runs = component.is_some_and(|it| it.lifecycle == ComponentLifecycle::Running);
            let mail = mailbox.mail.lock_recover();
            !runs || (mail.ended.is_none() && mailbox.works.load(Ordering::Acquire))
        });
        followed
    }

    /// How far the store of a logged graph is behind. None without a runner or when its store has
    /// failed, and for a memory graph.
    pub(crate) fn line(&self) -> Option<drasi_graph_runner::LineNow> {
        self.running.upgrade()?.runner.line().ok()?
    }

    /// S4, S7: the ports of the component now; None for one that is not in the flow.
    pub(crate) fn ports_of(&self, id: &ComponentId) -> Option<ComponentPorts> {
        self.running.upgrade()?.runner.ports_of(id).ok()
    }
}

/// How the graph asks the work of a component to end.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    /// At once, and the hook `pause` comes next.
    Pause,
    /// After the drain, or at once with `Abort`.
    Stop(StopMode),
}

/// New settings for an object that works (UF4), with who waits for the answer.
pub(super) struct NewSettings {
    pub(super) update: ComponentUpdateExecution,
    /// The settings, or why they have no value.
    pub(super) settings: anyhow::Result<Value>,
    /// The object goes on with the settings that it has when it refuses these: the change is
    /// open, and is put back (choice 52).
    pub(super) goes_on: bool,
    /// The refusal, for an object that goes on.
    pub(super) reply: SettingsReply,
}

type SettingsReply = oneshot::Sender<Option<anyhow::Error>>;

/// What became of the new settings that came while a component worked.
pub(super) struct SettingsOfWork {
    pub(super) requests: UnboundedReceiver<NewSettings>,
    /// The runner has them, and has not answered yet.
    given: Option<(ComponentUpdateExecution, bool, SettingsReply)>,
}

impl SettingsOfWork {
    pub(super) fn new(requests: UnboundedReceiver<NewSettings>) -> Self {
        Self {
            requests,
            given: None,
        }
    }
}

/// One component in the runner, for an operation on it.
pub(super) struct Link {
    running: Arc<Running>,
    id: ComponentId,
    mailbox: Arc<Mailbox>,
    store: Option<Arc<ComponentStore>>,
    problem: Option<String>,
    is_logged: bool,
    is_in_memory: bool,
    changes: MetadataChanges,
}

impl Link {
    /// The component was to take new settings that have no value, so its object does not hear of
    /// them. It counts as a change of the settings that failed, whether the component works or
    /// rests.
    pub(super) fn settings_have_no_value(&self) {
        if let Some(counters) = &self.running.counters {
            counters.settings_have_no_value(&self.id);
        }
    }

    /// The store of the component, to open before its object is built.
    pub(super) fn store(&self) -> Option<Arc<ComponentStore>> {
        self.store.clone()
    }

    fn error(
        &self,
        operation: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> GraphError {
        GraphError::Component {
            component: self.id.clone(),
            operation,
            source: LifecycleError::terminal(source).into(),
        }
    }

    /// What the runner said of the end of an object. It has none any more when the store of the log
    /// has failed (L4).
    fn is_done(&self, operation: &'static str, ended: Result<(), RunnerError>) -> GraphResult<()> {
        match ended {
            Ok(()) | Err(RunnerError::StoreFailed(_)) => Ok(()),
            Err(error) => Err(self.error(operation, error)),
        }
    }

    /// The graph's side of the component, to build its object with.
    ///
    /// # Errors
    ///
    /// Returns why the runner does not have the component as the graph wants it.
    pub(super) fn graph_side(&self) -> GraphResult<Arc<dyn GraphSide>> {
        if let Some(problem) = &self.problem {
            return Err(GraphError::Component {
                component: self.id.clone(),
                operation: "add to the data flow",
                source: LifecycleError::terminal(anyhow::anyhow!(problem.clone())).into(),
            });
        }
        let side = self.running.runner.graph_side(&self.id);
        side.map_err(|error| self.error("add to the data flow", error))
    }

    /// The component goes on with its data, and has this configuration from now on: its object
    /// gets new settings, or starts. In a logged graph the next write of the component has the
    /// record of it, so nobody waits for the store. Nothing is compared: when an input is another
    /// one now, the runner has erased the data by itself (LG3). In a memory graph this does
    /// nothing, and the store of the component has a record of its own.
    ///
    /// A component that stayed although a change was to remove it has another beginning in the
    /// configuration. The log gets that record with a write of its own: the component can be at
    /// rest until the process ends, and the next one would find the data of another life.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner.
    pub(super) fn goes_on_with(&self, configured: &Configured) -> GraphResult<()> {
        if !self.is_logged {
            return Ok(());
        }
        let runner = &self.running.runner;
        let operation = "keep the record of its data";
        let old = runner.record_of(&self.id);
        let old = old.map_err(|error| self.error(operation, error))?;
        let record = configured.goes_on_in_the_log(old.as_deref());
        let (record, at_once) = record.map_err(|error| self.error(operation, error))?;
        let has = match at_once {
            true => runner.has_record_at_once(&self.id, record),
            false => runner.has_record(&self.id, record),
        };
        has.map_err(|error| self.error(operation, error))
    }

    /// The store of the component is closed for the object that had it, and is empty when
    /// the next one begins again. In a logged graph the next object empties it ([`Wired::built`]).
    /// Nothing but the store has the data of one in memory, so that stays open for an object
    /// that goes on with the data (G6).
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(super) async fn closes_the_store(&self, keeps_data: bool) -> GraphResult<()> {
        match keeps_data && self.is_in_memory {
            true => Ok(()),
            false => self.closes(keeps_data).await,
        }
    }

    async fn closes(&self, keeps_data: bool) -> GraphResult<()> {
        if !keeps_data {
            self.mailbox.begins_again.store(true, Ordering::Release);
        }
        // An exchange that did not end has opened the one of the next object.
        let of_the_next = self.mailbox.of_the_next.lock_recover().clone();
        for store in self.store.iter().chain(&of_the_next) {
            let closed = store.close(!keeps_data).await;
            closed.map_err(|error| self.error("close the store", error))?;
        }
        *self.mailbox.of_the_next.lock_recover() = None;
        Ok(())
    }

    /// The store to open for the object that comes: the one of its new place, or the one that
    /// the component has. None when that is open ([`Self::closes_the_store`]).
    pub(super) fn store_for(&self, place: Option<&NewPlace>) -> Option<Arc<ComponentStore>> {
        let Some(place) = place else {
            let is_open = self.is_in_memory && !self.mailbox.begins_again.load(Ordering::Acquire);
            return self.store().filter(|_| !is_open);
        };
        let store = place.store();
        self.mailbox.of_the_next.lock_recover().clone_from(&store);
        store
    }

    /// A change loses the data of a component that has no object (G6). `kept` is the object
    /// that left the data; that of a logged graph can be from another process.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner.
    pub(super) async fn loses_its_data(&self, kept: Option<ObjectNumber>) -> GraphResult<()> {
        self.mailbox.begins_again.store(true, Ordering::Release);
        match kept {
            Some(kept) => self.gives_up_the_data(kept).await,
            None => Ok(()),
        }
    }

    /// The data that the runner kept of an object that is gone waits for no other one. That of
    /// a logged graph is no object's (LG2), and goes with the next one ([`Wired::built`]).
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner.
    pub(super) async fn gives_up_the_data(&self, of: ObjectNumber) -> GraphResult<()> {
        if self.is_logged {
            return Ok(());
        }
        let running = &self.running;
        let gone = running.calls(|runner| runner.object_gone(&self.id, of));
        gone.await
            .map_err(|error| self.error("give up the data", error))?;
        self.mailbox.has_run.store(false, Ordering::Release);
        Ok(())
    }

    /// Whether what the log has of the component is data of this configuration, and the record of
    /// the data from now on.
    fn has_its_data(
        &self,
        configured: Option<&Configured>,
    ) -> GraphResult<(bool, Option<Arc<[u8]>>)> {
        let Some(configured) = configured else {
            return Ok((false, None));
        };
        let operation = "read the record of its data";
        let old = self.running.runner.record_of(&self.id);
        let old = old.map_err(|error| self.error(operation, error))?;
        let record = configured.of_the_log(old.as_deref());
        let (record, stays) = record.map_err(|error| self.error(operation, error))?;
        Ok((stays, Some(record)))
    }

    /// Asks the work to end.
    async fn ask(&self, ask: Ask) -> GraphResult<()> {
        let operation = match ask {
            Ask::Stop(_) => "stop",
            Ask::Pause => "pause",
        };
        let asked = self.running.calls(|runner| match ask {
            Ask::Stop(mode) => runner.stops(&self.id, mode),
            Ask::Pause => runner.pauses(&self.id),
        });
        match asked.await {
            // The work ends already, and its end comes to the mailbox. After a fault of
            // the runner, and when its store has failed, every object comes back.
            Ok(())
            | Err(
                RunnerError::HasFailed(_)
                | RunnerError::Stops(_)
                | RunnerError::DoesNotWork(_)
                | RunnerError::Poisoned(_)
                | RunnerError::StoreFailed(_),
            ) => Ok(()),
            Err(error) => Err(self.error(operation, error)),
        }
    }

    /// Why the work failed, for the record of the component.
    fn failed(&self, failure: &Failure) -> GraphError {
        let cause = match failure {
            Failure::LostItsPlace(inputs) => LostPlace(inputs.clone()).into(),
            failure => anyhow::anyhow!("{failure}"),
        };
        let cause = if failure.is_retryable() {
            LifecycleError::retryable(cause)
        } else {
            LifecycleError::terminal(cause)
        };
        GraphError::Component {
            component: self.id.clone(),
            operation: "process",
            source: cause.into(),
        }
    }
}

/// What an object leaves behind when it is disposed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Leaves {
    /// The component leaves the graph, and its data is erased (P10).
    TheGraph,
    /// The next object begins again, so the data of the component is emptied (G6).
    Nothing,
    /// The next object goes on with the data, and the component has no object until then.
    ItsData,
    /// The runner forgets the object. What the store has stays there.
    ItsStore,
}

/// The object of a component with its place in the runner.
///
/// This is the one way from the controller to both, and [`wired`] makes it: an operation
/// cannot have the one and forget the other.
pub(super) struct Wired<'a> {
    link: &'a Link,
    held: &'a mut HeldObject,
}

/// The component of an operation and its place in the data flow; `None` for a component
/// that has no object.
///
/// # Errors
///
/// Returns an error for an object without a place in the runner.
pub(super) fn wired<'a>(
    link: Option<&'a Link>,
    component: &'a mut NodeObject,
) -> GraphResult<Option<Wired<'a>>> {
    match (link, component.held()) {
        (Some(link), Some(held)) => Ok(Some(Wired { link, held })),
        (_, None) => Ok(None),
        (None, Some(_)) => Err(GraphError::internal(
            "the object of a component is not in the data flow",
        )),
    }
}

impl Wired<'_> {
    /// `initialize` has returned: the runner knows the object. With `keeps_data` it goes on
    /// with the data of the object before it, which the runner still names, and it begins
    /// again otherwise (G6).
    ///
    /// In a logged graph the data is that of the graph, and no object has to be there before:
    /// each object goes on, also the first one of a process (LG2, LG4), when the record that the
    /// log has with the data fits this configuration. So a loss holds over the end of the process,
    /// wherever it comes, and nobody has to wait until the store has the erase.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner. The slot keeps the object.
    pub(super) async fn built(
        &mut self,
        keeps_data: bool,
        configured: Option<&Configured>,
    ) -> GraphResult<()> {
        let running = &self.link.running;
        let mailbox = &self.link.mailbox;
        let (keeps_data, record) = match self.link.is_logged {
            true => self.link.has_its_data(configured)?,
            false => (keeps_data, None),
        };
        let mut goes_on = keeps_data;
        loop {
            let (object, index) = match self.held.take() {
                HeldObject::New(object, index) => (object, index),
                other => {
                    *self.held = other;
                    return Ok(());
                }
            };
            let (id, runner) = (&self.link.id, &running.runner);
            let refused = match runner.built(id, object, goes_on, record.clone()) {
                Ok(object) => {
                    if !keeps_data {
                        mailbox.has_run.store(false, Ordering::Release);
                    }
                    mailbox.begins_again.store(false, Ordering::Release);
                    *self.held = HeldObject::Back {
                        object: Returned::Whole(object),
                        ended_by: None,
                    };
                    self.gets_its_index(index)?;
                    // It does not start before that, or data flows while the switch is off.
                    while !running.switches.gives(&self.link.id) {
                        running.has_room().await;
                    }
                    return Ok(());
                }
                Err(refused) => refused,
            };
            *self.held = HeldObject::New(refused.object, index);
            match refused.error {
                RunnerError::WaitsForTheStore => running.has_room().await,
                // The data is damaged, so there is nothing to go on with.
                RunnerError::Torn(_) if goes_on => goes_on = false,
                error => return Err(self.link.error("name the object", error)),
            }
        }
    }

    /// `initialize` has returned for an object with another place in the flow: the runner
    /// exchanges the two objects, their plans and their inputs in one step, and the new one
    /// begins again (G6). Its readers go on, and restart completely when it begins (B7).
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner. The slot keeps the object, and the call can be made
    /// again.
    pub(super) async fn built_with(
        &mut self,
        place: &Arc<NewPlace>,
        configured: &Configured,
    ) -> GraphResult<()> {
        let running = &self.link.running;
        let record = match self.link.is_logged {
            true => self.link.has_its_data(Some(configured))?.1,
            false => None,
        };
        loop {
            let (object, index) = match self.held.take() {
                HeldObject::New(object, index) => (object, index),
                other => {
                    *self.held = other;
                    return Ok(());
                }
            };
            let exchanged = running
                .runner
                .built_with(&place.prepared, object, record.clone());
            let refused = match exchanged {
                Ok(exchanged) => {
                    let mailbox = &self.link.mailbox;
                    mailbox.has_run.store(false, Ordering::Release);
                    mailbox.begins_again.store(false, Ordering::Release);
                    *mailbox.of_the_next.lock_recover() = None;
                    *self.held = HeldObject::Back {
                        object: Returned::Whole(exchanged.object),
                        ended_by: None,
                    };
                    running.exchanged.lock_recover().push(Moved {
                        id: self.link.id.clone(),
                        place: place.clone(),
                        had: OldPlace {
                            index: exchanged.old_plan.index,
                            store: self.link.store(),
                        },
                    });
                    return self.gets_its_index(index);
                }
                Err(refused) => refused,
            };
            *self.held = HeldObject::New(refused.object, index);
            match refused.error {
                RunnerError::WaitsForTheStore => running.has_room().await,
                error => return Err(self.link.error("exchange the objects", error)),
            }
        }
    }

    /// The object is the one of the component now, and so is the index that it was built with
    /// (rule 40 of `spec/rules/drasilib-as-a-unit.md`).
    fn gets_its_index(&self, index: Option<LaterIndex>) -> GraphResult<()> {
        let Some(index) = index else { return Ok(()) };
        let given = self.link.running.runner.gives_index(&self.link.id, &index);
        given.map_err(|error| self.link.error("give the object its index", error))
    }

    /// The component is Running: the runner has the object until its work has ended, by
    /// a request in `asked` or by a failure. The object is back then. A later request
    /// that asks for more, such as `Abort` during a drain, is heard too.
    ///
    /// `by` says who asked for the start: only a person ends the error of a component
    /// that lost its place (G9).
    ///
    /// # Errors
    ///
    /// Returns the failure of the work, the refusal of new settings, and `damaged` of its
    /// message for an object that a panic damaged.
    pub(super) async fn work(
        &mut self,
        slot: &InstanceSlot,
        by: StartedBy,
        asked: &mut watch::Receiver<Option<Ask>>,
        settings: &mut SettingsOfWork,
        damaged: impl FnOnce(String) -> GraphError,
    ) -> GraphResult<()> {
        // The drain of a stop that was withdrawn had no hook, so nothing said yet that it
        // is over.
        if let HeldObject::Back {
            ended_by: Some(EndedBy::Stop(_)),
            ..
        } = self.held
        {
            self.rests().await?;
        }
        loop {
            let object = match self.held.take() {
                HeldObject::Back {
                    object: Returned::Whole(object),
                    ..
                } => object,
                other => {
                    *self.held = other;
                    return Err(GraphError::internal(format!(
                        "component {} has no object that can work",
                        self.link.id
                    )));
                }
            };
            let running = &self.link.running;
            let Err(refused) = running.runner.runs(object, by) else {
                break;
            };
            *self.held = HeldObject::Back {
                object: Returned::Whole(refused.object),
                ended_by: None,
            };
            match refused.error {
                RunnerError::WaitsForTheStore => running.has_room().await,
                error => return Err(self.link.error("start the work", error)),
            }
        }
        let _works = Works::begins(&self.link.mailbox, &self.link.changes);
        let refuses = |update: Arc<str>, source| {
            let error = GraphError::Component {
                component: self.link.id.clone(),
                operation: "take its new settings",
                source,
            };
            let failure = super::failure(error, super::Operation::Reconfigure.phase());
            let cause = failure.cause.clone();
            slot.refuses(update, failure);
            Some(cause)
        };
        let changes = &self.link.changes;
        let answers = |reply: SettingsReply, told| {
            let _ = reply.send(told);
            // The graph can have stopped waiting for it, and looks again.
            changes.notify();
        };
        // An error on the way out leaves the object with the runner, as a cancelled
        // operation does, and `recover` gets it back.
        let mut refused = None;
        let ended = loop {
            let ask = *asked.borrow_and_update();
            if let Some(ask) = ask.filter(|_| refused.is_none()) {
                self.link.ask(ask).await?;
            }
            let mailbox = &self.link.mailbox;
            tokio::select! {
                biased;
                said = mailbox.says() => {
                    let answer = match said {
                        Said::Answer(answer) => answer,
                        Said::End(ended) => break ended,
                    };
                    let Some((update, goes_on, reply)) = settings.given.take() else { continue };
                    let mut told = None;
                    match answer {
                        SettingsAnswer::Taken => slot.takes(update.operation_id),
                        SettingsAnswer::Refused(error) if goes_on => told = Some(hook_error(error)),
                        SettingsAnswer::Refused(error) => {
                            refused = refuses(update.operation_id, hook_error(error));
                        }
                        // The controller looks at the state again (`updateDue`, `needsNew`).
                        SettingsAnswer::WorkEnded | SettingsAnswer::Panicked => {}
                    }
                    if refused.is_some() {
                        self.link.ask(Ask::Stop(StopMode::Abort)).await?;
                    }
                    answers(reply, told);
                }
                Some(new) = settings.requests.recv(), if settings.given.is_none() && refused.is_none() => {
                    match new.settings {
                        Ok(value) => {
                            let given = self.link.running.calls(|runner| {
                                runner.settings_changed(&self.link.id, value.clone())
                            });
                            if given.await.is_ok() {
                                settings.given = Some((new.update, new.goes_on, new.reply));
                            } else {
                                // The work ends already.
                                let _ = new.reply.send(None);
                            }
                        }
                        Err(error) => {
                            self.link.settings_have_no_value();
                            let mut told = None;
                            if new.goes_on {
                                told = Some(error);
                            } else {
                                refused = refuses(new.update.operation_id, error);
                                self.link.ask(Ask::Stop(StopMode::Abort)).await?;
                            }
                            answers(new.reply, told);
                        }
                    }
                }
                heard = asked.changed() => {
                    // The controller is gone, and so is this operation.
                    heard.map_err(|_| GraphError::ControllerClosed)?;
                }
            }
        };
        let failure = self.put_back(ended, damaged);
        match (refused, failure) {
            (Some(cause), _) => Err(GraphError::Reported { cause }),
            (None, failure) => failure.map_or(Ok(()), Err),
        }
    }

    /// The object is back. Returns why its work failed.
    fn put_back(
        &mut self,
        ended: Ended,
        damaged: impl FnOnce(String) -> GraphError,
    ) -> Option<GraphError> {
        let panicked = match &ended.object {
            Returned::Whole(_) => None,
            Returned::Damaged { panic, .. } => Some(damaged(panic.clone())),
        };
        *self.held = HeldObject::Back {
            object: ended.object,
            ended_by: Some(ended.by),
        };
        panicked.or_else(|| ended.failure.map(|failure| self.link.failed(&failure)))
    }

    /// Takes the object back when an operation that was cancelled left it with the
    /// runner: the work ends at once, without a drain. The time limit is the one of
    /// the operation that calls it, and a later call goes on where this one ended.
    ///
    /// Returns the failure of the work that came with the object, which nobody has
    /// recorded yet.
    ///
    /// # Errors
    ///
    /// Returns an error of the runner.
    pub(super) async fn recover(
        &mut self,
        damaged: impl FnOnce(String) -> GraphError,
    ) -> GraphResult<Option<GraphError>> {
        if !matches!(self.held, HeldObject::WithTheRunner) {
            return Ok(None);
        }
        self.link.ask(Ask::Stop(StopMode::Abort)).await?;
        let ended = loop {
            // The operation that waited for an answer is gone.
            if let Said::End(ended) = self.link.mailbox.says().await {
                break ended;
            }
        };
        Ok(self.put_back(ended, damaged))
    }

    /// Whether the hook `stop` that comes next is told `Abort`: the work ended with a
    /// failure, or at once by force.
    pub(super) fn was_cut(&self) -> bool {
        matches!(
            self.held,
            HeldObject::Back {
                ended_by: Some(
                    EndedBy::Failure | EndedBy::StoreFailed | EndedBy::Stop(StopMode::Abort)
                ),
                ..
            }
        )
    }

    /// The component is at rest: its hook `stop` has returned, or a drain without a hook
    /// is over.
    pub(super) async fn rests(&mut self) -> GraphResult<()> {
        let rests = self
            .link
            .running
            .calls(|runner| runner.rests(&self.link.id));
        self.link.is_done("stop", rests.await)?;
        if let HeldObject::Back { ended_by, .. } = self.held {
            *ended_by = None;
        }
        Ok(())
    }

    /// The hook `dispose` has returned, so its store is closed (P6).
    ///
    /// # Errors
    ///
    /// Returns the refusal of the runner, an error for an object that it still has, and
    /// the error of a store that does not close.
    pub(super) async fn disposed(&mut self, leaves: Leaves) -> GraphResult<()> {
        if matches!(self.held, HeldObject::WithTheRunner) {
            return Err(GraphError::internal(format!(
                "component {} is disposed while its work goes on",
                self.link.id
            )));
        }
        // First the store, which can fail or be cut: this is called again then, and the
        // runner takes the end of an object only once.
        let erases = matches!(leaves, Leaves::TheGraph | Leaves::Nothing);
        self.link.closes(!erases).await?;
        let mailbox = &self.link.mailbox;
        let (id, running) = (&self.link.id, &self.link.running);
        let gone = match (leaves, &self.held) {
            (Leaves::TheGraph, _) => running.calls(|runner| runner.leaves(id)).await,
            // The data waits in the runner for the next object, and until that is built the
            // component has none (G6, G10). What has run is the data, so `has_run` stays.
            (Leaves::ItsData, HeldObject::Back { object, .. }) => {
                let object = object.number();
                let gone = running.calls(|runner| runner.object_gone_data_stays(id, object));
                return self.link.is_done("dispose", gone.await);
            }
            (_, HeldObject::Back { object, .. }) => {
                let object = object.number();
                running.calls(|runner| runner.object_gone(id, object)).await
            }
            // The runner never knew it, or it has it still, which is refused above. What
            // it keeps is of an object from before this one.
            (_, HeldObject::New(..) | HeldObject::WithTheRunner) => return Ok(()),
        };
        self.link.is_done("dispose", gone)?;
        mailbox.has_run.store(false, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;

    use drasi_contracts::contract::Activity;

    use super::*;
    use crate::{
        graph::{
            ComponentGeneration, ComponentHealth, GraphRevision, OperationEpoch, RealizationState,
        },
        observability::{
            MetricRegistrationContext, RegistrationLimits, TelemetryOptions, TelemetryProfile,
            TelemetrySettings,
        },
        test_fixtures::metrics::RecordingMetrics,
    };

    /// A component that the runner refused keeps the reason until the runner takes it,
    /// and the runner is asked again at the next change. It hears then that the component is
    /// Failed, although that is not new.
    #[tokio::test]
    async fn a_component_that_the_runner_refused_is_added_at_a_later_change() {
        let id = crate::test_fixtures::component_id(1);
        let wanted = || DesiredFlow {
            wanted: vec![(
                id.clone(),
                "orders".to_owned(),
                Role::Source,
                Ok(Ports::default()),
                FlowSettings::default(),
            )],
            left_out: Vec::new(),
            inputs: Vec::new(),
        };
        let running =
            Arc::new(Running::new(MetadataChanges::default(), None, None).expect("a runner"));
        // The place of the component is taken, so the runner refuses it.
        let (plan, _) = component_stores::plan(
            id.clone(),
            "other".into(),
            Role::Source,
            Ports::default(),
            &FlowSettings::default(),
            false,
        );
        running.runner.add(plan).expect("added");
        let mut flow = DataFlow {
            running: Some(running.clone()),
            ..DataFlow::default()
        };
        let now = Components::unit(id.clone(), has_failed_to_be_built());
        for _ in 0..2 {
            flow.follow(wanted(), &BTreeMap::new());
            flow.tells_who_is_failed(&now);
            let link = flow.link(&id).expect("a member");
            assert!(link.graph_side().is_err());
        }
        running.runner.remove(&id).expect("removed");
        flow.follow(wanted(), &BTreeMap::new());
        flow.tells_who_is_failed(&now);
        let gauges = running.runner.gauges_of(&id).expect("it is there");
        assert_eq!(gauges.activity, Activity::Failed);
        let link = flow.link(&id).expect("a member");
        assert!(link.graph_side().is_ok());
        assert!(link.store().is_some());
        flow.close().await;
    }

    fn has_failed_to_be_built() -> ObservedComponent {
        ObservedComponent {
            generation: ComponentGeneration(1),
            operation: OperationEpoch(1),
            read_epoch: OperationEpoch(1),
            revision: GraphRevision(1),
            realization: RealizationState::CreationFailed,
            lifecycle: ComponentLifecycle::Stopped,
            health: ComponentHealth::Unknown,
            failure: None,
            waiting_for: Vec::new(),
            deferred: false,
            exhausted: false,
            started: false,
            to_run: true,
            skipped_inputs: 0,
            retries: 0,
            transition_time: chrono::Utc::now(),
        }
    }

    /// The test holds the runner, as an operation can.
    #[tokio::test(start_paused = true)]
    async fn no_gauge_has_a_value_when_a_close_has_returned() {
        let metrics = RecordingMetrics::default();
        let context = MetricRegistrationContext::new(
            Arc::new(metrics.clone()),
            RegistrationLimits::default(),
        );
        let settings = TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false);
        let telemetry = TelemetryOptions::new(settings).with_instance_id("shop");
        let telemetry = telemetry.with_metric_context(context.expect("a context"));
        let telemetry = telemetry.resolve("graph", None).expect("the telemetry");
        let counters = FlowCounters::of(&telemetry);
        let orders = crate::test_fixtures::component_id(1);
        let scoped = ScopedComponent::new(orders.clone(), crate::graph::ComponentRole::Source);
        counters
            .iter()
            .for_each(|it| it.describes([scoped.clone()]));
        let running = Running::new(MetadataChanges::default(), None, counters);
        let running = Arc::new(running.expect("a runner"));
        let (plan, _) = component_stores::plan(
            orders,
            "orders".into(),
            Role::Source,
            Ports::default(),
            &FlowSettings::default(),
            false,
        );
        running.runner.add(plan).expect("added");
        let is_stopped = |value: f64| {
            let gauges = metrics.matching("drasi.component.activity", &[("activity", "stopped")]);
            gauges.iter().any(|it| it.gauge == value)
        };
        metrics.wait_for(|| is_stopped(1.0)).await;
        let mut flow = DataFlow {
            running: Some(running.clone()),
            ..DataFlow::default()
        };
        flow.close().await;
        assert!(is_stopped(0.0));
    }

    /// Both threads are held, so the task cannot end: a close that returns then has left it
    /// behind, and so has one that is called again after it was cancelled.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_close_returns_only_after_the_task_that_reads_the_events_has_ended() {
        let running =
            Arc::new(Running::new(MetadataChanges::default(), None, None).expect("a runner"));
        let mailboxes = running.mailboxes.clone();
        let mut flow = DataFlow {
            running: Some(running),
            ..DataFlow::default()
        };
        let mut threads = Vec::new();
        for _ in 0..2 {
            let (holds, held) = oneshot::channel();
            let (release, released) = std::sync::mpsc::channel::<()>();
            tokio::spawn(async move {
                holds.send(()).expect("the test waits");
                // The end of the sender releases it.
                let _ = released.recv();
            });
            held.await.expect("the thread is held");
            threads.push(release);
        }
        for _ in 0..2 {
            let closed = flow.close().now_or_never();
            assert!(closed.is_none(), "it returned while the task was alive");
        }
        drop(threads);
        flow.close().await;
        // The runner and this test have them, and the task does not any more.
        assert_eq!(Arc::strong_count(&mailboxes), 2);
        flow.close().await;
    }
}
