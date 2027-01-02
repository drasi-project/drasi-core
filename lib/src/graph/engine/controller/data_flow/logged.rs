// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The log of a logged graph, and the beginning of its runner (M1, L1, L2).
//!
//! All data of a logged graph is in one store: its log. The runner begins with that log and
//! with the whole graph, so it is not made when the first component comes, as in a memory
//! graph, but when the store is there. The controller looks for that after each
//! construction of resources and in its loop ([`next_of_the_log`]), and takes the
//! next step then ([`log_goes_on`]):
//!
//! 1. The store of the log has a handle, and it can keep a log. The log is opened, once, by a
//!    task of its own, so that a slow store holds up nothing else.
//! 2. The runner is made from the whole graph and the log, and the builds go on. What the log
//!    has of a component is there before its object, which goes on with that (L4, LG4). What the
//!    log has and the graph lacks is erased by the first write (LG3).
//!
//! That write must not erase the data of a component that the graph has. So the runner gets the
//! whole definition, also each component that has no plan now ([`Trial::without`]): one whose
//! plugin is not installed, for example. It keeps what the log has of that component as a place
//! holder ([`super::PlaceHolder`]), and every other component runs. One of which the log has
//! nothing comes with its plan, as in a memory graph ([`follow_graph`]).
//!
//! Nothing is compared here. Each object gets the data of its component only when the record that the
//! log has with the data fits the configuration ([`super::Wired::built`],
//! `component_stores/made_with.rs`). The configuration has each change at once, and the log comes
//! later. So data that a change has lost does not come back, wherever the process ended (G6, LG3):
//! the log has the erase by then, or a record that does not fit.
//!
//! The data of a component stays when it has no object. So with another place in the flow, such as
//! other ports or other inputs, it loses something without an object too, and also when it ran last in
//! an earlier process: the runner says who has something to lose ([`super::Places::has_run`]). One
//! that has an object gets the other place with the next one, as in a memory graph, and one without
//! an object at once ([`super::Places::gets_its_place`]). Both stay in the flow, so their readers keep
//! their objects.
//!
//! Until the log is open each component waits ([`waits_for_the_log`]), and none has failed (T2,
//! D2). A log that does not open is tried again after a time, because nobody says when its
//! other owner has gone. A store that fails later is the same: the runner has ended, every object
//! goes, and the graph begins again with the log as the store has it
//! ([`super::super::begins_anew`]).
//!
//! The store can be as far behind the graph as it may be (L2). The controller does not wait for it:
//! what the runner had no room for ([`super::WithoutRoom`]) is done by the same step, when the
//! store has gone on.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use drasi_contracts::{
    contract::{
        graph_side::{ReadInPort as _, ReadPorts as _},
        ComponentId, Ports,
    },
    runtime::reconnect,
    sync::MutexExt as _,
    FlowSettings, Role,
};
use drasi_core::{
    graph::StateStore,
    interface::{GraphLog, GraphLogError},
};
use drasi_core_types::StorageScope;
use drasi_graph_runner::{Input, LogOptions, Runner, RunnerError, WholeGraph};
use futures::future::BoxFuture;
use tokio::{sync::watch, task::JoinHandle, time::Instant};

use super::{
    desired_flow, follow_graph, has_out_port, provider_of, DataFlow, DesiredFlow, Graph, Mailbox,
    Mailboxes, Member, NotMade, PlaceHolder, Places, Running,
};
use crate::graph::{
    component_stores,
    engine::{
        controller::{cancelled, Operations},
        GraphResult, ResourceHandle,
    },
    DependencyWait, GraphError, GraphRevision, LogOfGraph, QueryStateStoreResource,
};

/// The time limits of the wait before the next try of a log that did not open.
const FIRST_TRY_AGAIN: Duration = reconnect::RECONNECT_INITIAL;
const LAST_TRY_AGAIN: Duration = reconnect::RECONNECT_MAX;

type Opened = Result<Arc<dyn GraphLog>, GraphLogError>;

/// How far the opening of the log is.
#[derive(Default)]
pub(super) enum ItsLog {
    #[default]
    Closed,
    /// A task opens it. The sender of `ended` goes with the task.
    Opens {
        store: Arc<dyn StateStore>,
        /// How many tries with this store came before.
        tries: u32,
        task: JoinHandle<Opened>,
        ended: watch::Receiver<()>,
    },
    /// It is open. The runner has it, or is made next.
    Open {
        store: Arc<dyn StateStore>,
        tries: u32,
        log: Arc<dyn GraphLog>,
        /// What the store had when it was opened.
        began_at: u64,
    },
    /// It is not open, and the graph cannot begin with this store.
    Waits(Wait),
}

impl ItsLog {
    fn open(store: Arc<dyn StateStore>, tries: u32, log: Arc<dyn GraphLog>) -> Self {
        let began_at = log.stored_through();
        Self::Open {
            store,
            tries,
            log,
            began_at,
        }
    }
}

pub(super) struct Wait {
    store: Arc<dyn StateStore>,
    why: String,
    /// The desired graph for which it was tried. Another one is a reason to try again.
    desired: DesiredNow,
    /// The next try.
    again: Instant,
    tries: u32,
}

/// The revision of the desired graph, and its components that wait for their change: when that is
/// applied they are in the graph, and the revision stays.
type DesiredNow = (GraphRevision, BTreeSet<ComponentId>);

fn desired_now(graph: &Graph) -> DesiredNow {
    let open = graph.open_change.as_ref();
    let waits = open.map(|open| open.waits.clone());
    (graph.snapshot.revision, waits.unwrap_or_default())
}

/// The state store behind this handle.
fn store_of(handle: &ResourceHandle) -> Option<Arc<dyn StateStore>> {
    let resource = handle.get::<QueryStateStoreResource>().ok()?;
    Some(resource.0.clone())
}

/// The store of the log, when it is there and can keep one. What it is when it cannot, its
/// components say (`TypeDescription::unmet_needs`).
fn store_that_keeps_a_log(graph: &Graph) -> Option<Arc<dyn StateStore>> {
    let log = graph.data_flow.log.as_ref()?;
    let store = store_of(graph.resource_handles.get(&log.store)?)?;
    store.graph_log_store()?;
    Some(store)
}

/// The name of the log in its store. Two instances can share a store, and every instance has
/// the same graph ID.
fn name_of_the_log(graph: &Graph) -> String {
    let instance = StorageScope::new(&*graph.execution_scope);
    let graph = StorageScope::new(&*graph.snapshot.id);
    instance.nested(&graph).storage_key()
}

/// Begins to open the log when that is due, and returns the end of it. None when the graph
/// opens none now.
pub(in crate::graph::engine::controller) fn log_opens(
    graph: &mut Graph,
) -> Option<BoxFuture<'static, ()>> {
    let flow = &graph.data_flow;
    if flow.running.is_none() && !matches!(flow.its_log, ItsLog::Opens { .. }) {
        let store = store_that_keeps_a_log(graph)?;
        let is_due = match &flow.its_log {
            ItsLog::Closed => true,
            ItsLog::Waits(wait) => {
                !Arc::ptr_eq(&wait.store, &store)
                    || wait.desired != desired_now(graph)
                    || wait.again <= Instant::now()
            }
            ItsLog::Opens { .. } | ItsLog::Open { .. } => false,
        };
        // A graph without components has no data, as it has no runner in a memory graph.
        if is_due && !graph.order.is_empty() {
            let (name, limit) = (name_of_the_log(graph), graph.resource_construction_timeout);
            let (lives, ended) = watch::channel(());
            let opens = store.clone();
            let task = tokio::spawn(async move {
                let _lives = lives;
                let opened = async {
                    match opens.graph_log_store() {
                        Some(logs) => logs.open_log(&name).await,
                        None => Err(GraphLogError::Closed("the store keeps no log".to_owned())),
                    }
                };
                let opened = tokio::time::timeout(limit, opened).await;
                opened.unwrap_or_else(|_| {
                    let why = format!("the store did not open it within {limit:?}");
                    Err(GraphLogError::Closed(why))
                })
            });
            let tries = match &flow.its_log {
                ItsLog::Waits(wait) if Arc::ptr_eq(&wait.store, &store) => wait.tries,
                _ => 0,
            };
            graph.data_flow.its_log = ItsLog::Opens {
                store,
                tries,
                task,
                ended,
            };
        }
    }
    let ItsLog::Opens { ended, .. } = &graph.data_flow.its_log else {
        return None;
    };
    let mut ended = ended.clone();
    Some(Box::pin(
        async move { while ended.changed().await.is_ok() {} },
    ))
}

/// Ends when [`log_goes_on`] has something to do: the log is open or does not open, the time
/// for another try has come, or the store has gone on and a call of the runner that had no room
/// can be made. It ends too when the store has failed. It never ends in a memory graph.
pub(in crate::graph::engine::controller) fn next_of_the_log(
    graph: &mut Graph,
) -> BoxFuture<'static, ()> {
    if let Some(opens) = log_opens(graph) {
        return opens;
    }
    let flow = &graph.data_flow;
    match (&flow.running, &flow.its_log) {
        (Some(running), _) if flow.log.is_some() => {
            let (running, waits) = (running.clone(), !flow.places().without_room.0.is_empty());
            Box::pin(async move {
                tokio::select! {
                    () = running.has_room(), if waits => {}
                    _ = running.runner.store_has_failed() => {}
                }
            })
        }
        (None, ItsLog::Open { .. }) => Box::pin(std::future::ready(())),
        (None, ItsLog::Waits(Wait { again, .. })) if store_that_keeps_a_log(graph).is_some() => {
            Box::pin(tokio::time::sleep_until(*again))
        }
        _ => Box::pin(std::future::pending()),
    }
}

/// Takes the next step of the log: makes the runner with it when it is open, or says why the
/// graph waits. With a runner it gives that what the log lacks and what had no room. It can be
/// dropped at its await, and called again.
///
/// # Errors
///
/// Returns an error only when the graph is cancelled. A store that does not do its part is no
/// error of the graph, which waits for it (T2).
pub(in crate::graph::engine::controller) async fn log_goes_on(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
) -> GraphResult<()> {
    let flow = &graph.data_flow;
    if flow.running.is_none() || matches!(flow.its_log, ItsLog::Opens { .. }) {
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            () = begins(graph) => {}
        }
    }
    if graph.data_flow.running.is_some() {
        follow_graph(graph);
    }
    operations.dependencies_changed();
    Ok(())
}

async fn begins(graph: &mut Graph) {
    if let ItsLog::Opens {
        store, tries, task, ..
    } = &mut graph.data_flow.its_log
    {
        let (store, tries, opened) = (store.clone(), *tries, task.await);
        let opened = opened.unwrap_or_else(|error| Err(GraphLogError::Closed(error.to_string())));
        match opened {
            Ok(log) => graph.data_flow.its_log = ItsLog::open(store, tries, log),
            Err(error) => {
                let why = format!("the log of the graph does not open: {error}");
                waits(graph, (store, tries), why);
                return;
            }
        }
    }
    let ItsLog::Open {
        store, tries, log, ..
    } = &graph.data_flow.its_log
    else {
        return;
    };
    let (store, tries, log) = (store.clone(), *tries, log.clone());
    let now = store_that_keeps_a_log(graph);
    if now.is_none_or(|now| !Arc::ptr_eq(&now, &store)) {
        // The store went or was replaced while its log opened.
        drop(log);
        graph.data_flow.closes_the_log().await;
        return;
    }
    let limit = graph.resource_construction_timeout;
    let whole = desired_flow(graph);
    let made = graph.data_flow.makes_the_logged_runner(log, whole);
    let made = tokio::time::timeout(limit, made).await;
    let made = made.unwrap_or_else(|_| {
        Err(format!(
            "the log of the graph was not read within {limit:?}"
        ))
    });
    if let Err(why) = made {
        graph.data_flow.closes_the_log().await;
        waits(graph, (store, tries), why);
    }
}

/// The store of the log has failed, and no object is left. The runner and its places go, and the
/// log is opened again after a time (L4). That time grows while the store takes no write. Returns
/// why the store has failed.
pub(in crate::graph::engine::controller) async fn lets_the_runner_go(graph: &mut Graph) -> String {
    let flow = &mut graph.data_flow;
    let Some(running) = flow.running.take() else {
        return String::new();
    };
    let why = running.why_its_store_failed().unwrap_or_default();
    running.ends().await;
    *flow.its_places.lock_recover() = Places::default();
    // The next runner has counters of its own.
    flow.counters = None;
    let store = match &flow.its_log {
        ItsLog::Open {
            store,
            tries,
            log,
            began_at,
        } => {
            let has_stored = log.stored_through() > *began_at;
            Some((store.clone(), if has_stored { 0 } else { *tries }))
        }
        _ => None,
    };
    flow.closes_the_log().await;
    if let Some(store) = store {
        waits(
            graph,
            store,
            format!("the store of the graph has failed: {why}"),
        );
    }
    why
}

/// The graph does not begin with the log, and `why` can be over after a time.
fn waits(graph: &mut Graph, (store, tries): (Arc<dyn StateStore>, u32), why: String) {
    let again = Instant::now() + reconnect::delay(FIRST_TRY_AGAIN, LAST_TRY_AGAIN, tries, None);
    log::warn!("The graph {} waits: {why}", graph.snapshot.id);
    graph.data_flow.its_log = ItsLog::Waits(Wait {
        store,
        why,
        desired: desired_now(graph),
        again,
        tries: tries.saturating_add(1),
    });
}

/// What every component of a logged graph waits for while the graph has no runner (T2, D2).
/// None for a store that cannot keep a log: the component type says that.
pub(in crate::graph::engine::controller) fn waits_for_the_log(
    graph: &Graph,
) -> Option<DependencyWait> {
    let flow = &graph.data_flow;
    let is_over = || flow.running.is_none() || flow.store_has_failed();
    let log = flow.log.as_ref().filter(|_| is_over())?;
    if !graph.resource_handles.contains_key(&log.store) {
        let id = log.store.clone();
        return Some(DependencyWait::Resource { id });
    }
    store_that_keeps_a_log(graph)?;
    let why = match &flow.its_log {
        ItsLog::Waits(wait) => wait.why.clone(),
        _ => "the log of the graph is not open yet".to_owned(),
    };
    Some(needs_the_log(log, why))
}

/// What a component of a logged graph waits for that the runner does not have whole yet: the
/// store has no room for it (L2), or it is a place holder whose plan only the next process takes.
pub(in crate::graph::engine::controller) fn waits_for_room(
    graph: &Graph,
    id: &ComponentId,
) -> Option<DependencyWait> {
    let flow = &graph.data_flow;
    let log = flow.log.as_ref()?;
    let places = flow.places();
    let member = places.members.get(id);
    let why = match member.and_then(|member| Some((member.place_holder?, &member.problem))) {
        // Its build, or what it waits for, says why it has none.
        Some((PlaceHolder::HasNoPlan, _)) => return None,
        Some((PlaceHolder::WaitsForTheNextProcess, why)) => why.clone()?,
        None if places.without_room.0.contains(id) => {
            "the store is as far behind the graph as it may be".to_owned()
        }
        None => return None,
    };
    Some(needs_the_log(log, why))
}

fn needs_the_log(log: &LogOfGraph, reason: String) -> DependencyWait {
    DependencyWait::Need {
        key: "graph".into(),
        part: Some(format!("store `{}`", log.store_name())),
        lacks: None,
        reason,
    }
}

/// The desired graph, as a runner took it that has no log and runs nothing.
pub(super) struct Trial {
    places: Places,
    mailboxes: Mailboxes,
    /// The components that have no plan now, each with the reason. Its type is not there or
    /// cannot say its ports, the runner refused it or an input of it, or its bootstrap provider
    /// has no plan.
    pub(super) without: BTreeMap<ComponentId, String>,
}

fn has_in_port(ports: &Ports, name: &str) -> bool {
    ports.has_inputs_of_definition() || ports.in_ports().iter().any(|port| port.name() == name)
}

/// Why the components of the desired graph have no plan. `places` has those that a runner took,
/// and what it refused.
fn without_a_plan(desired: &DesiredFlow, places: &Places) -> BTreeMap<ComponentId, String> {
    let names: BTreeMap<_, _> = desired.each().map(|(id, name, _)| (id, name)).collect();
    let name = |id: &ComponentId| {
        names
            .get(id)
            .map_or_else(|| id.to_string(), |it| (*it).clone())
    };
    let left_out = desired.left_out.iter();
    let mut without: BTreeMap<_, _> = left_out.map(|it| (it.id.clone(), it.why.clone())).collect();
    // Each comes after its bootstrap provider.
    for (id, .., ports, flow) in &desired.wanted {
        let provider = provider_of(flow).and_then(|it| Some((it, without.get(it)?)));
        let member = places.members.get(id).filter(|member| member.is_taken);
        let why = match (ports, provider, member) {
            (Err(why), ..) => why.clone(),
            (Ok(_), Some((provider, why)), _) => {
                format!(
                    "its bootstrap provider `{}` cannot be built: {why}",
                    name(provider)
                )
            }
            (Ok(_), None, None) => {
                let refused = places
                    .members
                    .get(id)
                    .and_then(|member| member.problem.clone());
                refused.unwrap_or_else(|| "the data flow did not take it".to_owned())
            }
            (Ok(_), None, Some(_)) => continue,
        };
        without.insert(id.clone(), why);
    }
    // A sender without a plan is no reason (P4).
    let refused = places.unconnected.iter();
    let refused = refused.filter(|it| !without.contains_key(&it.input.sender));
    let refused = refused.filter_map(|it| match &it.why {
        NotMade::Refused(why) => Some((&it.input, why.as_str())),
        // This runner has no store and no objects.
        NotMade::WaitsForRoom | NotMade::AfterTheSwitchOf(_) => None,
    });
    let mut refused: Vec<_> = refused.collect();
    // The runner was not asked for an input whose other end has no plan.
    let ports_of = |id: &ComponentId| {
        let mut wanted = desired.wanted.iter();
        let (.., ports, _) = wanted.find(|(wanted, ..)| wanted == id)?;
        ports.as_ref().ok()
    };
    for input in &desired.inputs {
        if ports_of(&input.reader).is_some_and(|ports| !has_in_port(ports, &input.in_port)) {
            refused.push((input, "its kind has no such IN port now"));
        }
        if ports_of(&input.sender).is_some_and(|ports| !has_out_port(ports, &input.out_port)) {
            refused.push((input, "the kind of the sender has no such OUT port now"));
            // With its other ports it would begin again, and the data of both would be erased.
            // One whose lost port nobody reads begins again (G6): the log alone says that it had
            // that port.
            without.entry(input.sender.clone()).or_insert_with(|| {
                format!(
                    "its kind has no OUT port `{}` now, and its data has that port; `{}` reads it. \
                     It needs the kind that has the port, or a new definition",
                    input.out_port,
                    name(&input.reader)
                )
            });
        }
    }
    let has_none = |it: &ComponentId| without.contains_key(it);
    let refused = refused
        .into_iter()
        .filter(|(input, _)| !has_none(&input.reader));
    let refused = refused.map(|(input, why)| {
        let (port, sender) = (&input.in_port, name(&input.sender));
        let why = format!("its input `{port}` from `{sender}` is refused: {why}");
        (input.reader.clone(), why)
    });
    // The first reason of each.
    let refused: Vec<_> = refused.collect();
    for (reader, why) in refused {
        without.entry(reader).or_insert(why);
    }
    without
}

/// The whole graph for the beginning of the runner. `switched_on` says of each component if
/// its switch is on.
///
/// Each component is in one of the two lists. An input is that of a component without a plan, or
/// one that the trial took.
fn whole_graph(
    desired: DesiredFlow,
    trial: &Trial,
    switched_on: impl Fn(&ComponentId) -> bool,
) -> WholeGraph {
    let DesiredFlow {
        wanted,
        left_out,
        mut inputs,
    } = desired;
    let has_none = |id: &ComponentId| trial.without.contains_key(id);
    let (mut components, mut without_a_plan) = (Vec::new(), Vec::new());
    let mut keeps = |id: ComponentId, name: String, role: Role, flow: &FlowSettings| {
        let mut kept = component_stores::without_a_plan(id, name, role, flow);
        kept.switched_on = switched_on(&kept.id);
        without_a_plan.push(kept);
    };
    for (id, name, role, ports, flow) in wanted {
        match ports {
            Ok(ports) if !has_none(&id) => {
                let (mut plan, _) = component_stores::plan(id, name, role, ports, &flow, true);
                plan.switched_on = switched_on(&plan.id);
                components.push(plan);
            }
            _ => keeps(id, name, role, &flow),
        }
    }
    for it in left_out {
        keeps(it.id, it.name, it.role, &it.flow);
    }
    inputs.retain(|input| {
        has_none(&input.reader) || has_none(&input.sender) || trial.places.inputs.contains(input)
    });
    WholeGraph {
        components,
        without_a_plan,
        inputs,
    }
}

impl Places {
    /// The places of a logged runner that has begun with the desired graph and these inputs. A
    /// component without a plan is a place holder when the log has it. Else the runner does not
    /// have it, and it has no place.
    fn has_begun(
        &mut self,
        runner: &Runner,
        (desired, inputs): (&DesiredFlow, Vec<Input>),
        mailboxes: &Mailboxes,
        without: &BTreeMap<ComponentId, String>,
    ) -> Result<(), RunnerError> {
        self.is_logged = true;
        for member in self.members.values_mut() {
            member.store = None;
        }
        let mut mailboxes = mailboxes.lock_recover();
        for (id, name, flow) in desired.each() {
            let Some(why) = without.get(id) else {
                continue;
            };
            self.members.remove(id);
            mailboxes.remove(id);
            if runner.flow_of(id).is_err() {
                continue;
            }
            let mailbox = Arc::new(Mailbox::default());
            mailboxes.insert(id.clone(), mailbox.clone());
            let member = Member {
                name: name.clone(),
                ports: Ports::default(),
                flow: flow.clone(),
                mailbox,
                is_taken: true,
                store: None,
                problem: Some(why.clone()),
                has_left: false,
                leaves_later: false,
                desired: None,
                had: None,
                place_holder: Some(PlaceHolder::HasNoPlan),
            };
            self.members.insert(id.clone(), member);
        }
        let not_connected = runner.inputs_not_connected()?;
        self.inputs = inputs;
        self.inputs.retain(|input| !not_connected.contains(input));
        self.unconnected.clear();
        Ok(())
    }
}

impl DataFlow {
    /// What a runner that has no log takes of the desired graph. The logged one refuses the whole
    /// graph for what this one refuses of one component. No data flows here, so nobody counts.
    pub(super) fn tries(&self, desired: &DesiredFlow) -> anyhow::Result<Trial> {
        let tried = Running::new(self.changes.clone(), self.clock.clone(), None)?;
        let mut places = Places::default();
        let nobody = (&BTreeSet::new(), &BTreeMap::new());
        places.follow(&tried, desired.clone(), &BTreeMap::new(), nobody);
        let mailboxes = tried.mailboxes.clone();
        let without = without_a_plan(desired, &places);
        Ok(Trial {
            places,
            mailboxes,
            without,
        })
    }

    /// Makes the runner with the log and the whole graph. The runner has all of it or is not
    /// made, and a refusal has written nothing.
    ///
    /// # Errors
    ///
    /// Returns why the graph does not begin.
    async fn makes_the_logged_runner(
        &mut self,
        log: Arc<dyn GraphLog>,
        desired: DesiredFlow,
    ) -> Result<(), String> {
        let Some(settings) = self.log.clone() else {
            return Ok(());
        };
        let failed =
            |error: anyhow::Error| format!("the data flow of the graph did not begin: {error:#}");
        let trial = self.tries(&desired).map_err(failed)?;
        let is_on = |id: &ComponentId| self.switches.is_on(id);
        let graph = whole_graph(desired.clone(), &trial, is_on);
        let inputs = graph.inputs.clone();
        let runtime = tokio::runtime::Handle::try_current();
        let options = LogOptions {
            log,
            steps_behind: settings.steps_behind,
        };
        let made = Runner::logged(
            runtime.map_err(|error| failed(error.into()))?,
            Running::options(self.clock.clone(), self.counters.clone()),
            options,
            graph,
        );
        let made = made.await.map_err(|error| failed(error.into()))?;
        let Trial {
            mut places,
            mailboxes,
            without,
        } = trial;
        let begun = places.has_begun(&made.0, (&desired, inputs), &mailboxes, &without);
        begun.map_err(|error| failed(error.into()))?;
        let counters = self.counters.clone();
        let running = Running::over(made, mailboxes, self.changes.clone(), counters);
        *self.its_places.lock_recover() = places;
        self.has_a_runner(running);
        Ok(())
    }

    /// Closes the log, also one that is still opening. The runner has ended before. It can be
    /// called again, also after a call that was cancelled.
    pub(super) async fn closes_the_log(&mut self) {
        if let ItsLog::Opens {
            store, tries, task, ..
        } = &mut self.its_log
        {
            let (store, tries, opened) = (store.clone(), *tries, task.await);
            self.its_log = match opened {
                Ok(Ok(log)) => ItsLog::open(store, tries, log),
                _ => ItsLog::Closed,
            };
        }
        if let ItsLog::Open { log, .. } = &self.its_log {
            if let Err(error) = log.close().await {
                log::warn!("The log of the graph did not close well: {error}");
            }
        }
        self.its_log = ItsLog::Closed;
    }
}
