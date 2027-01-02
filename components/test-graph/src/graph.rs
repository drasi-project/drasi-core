// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeSet,
    fmt,
    future::{pending, ready, Future},
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        OnceLock,
    },
    time::Duration,
};

use drasi_contracts::contract::{
    Activity, Changes, Component, ComponentType, Error, GraphTime, PushError, Result,
};
use drasi_lib::{
    graph::LifecycleState,
    status::{ComponentFilter, ComponentInfo},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, ScriptedSource, WAIT};
use serde_json::Value;
use tokio::{select, sync::Mutex, time::timeout};

use crate::{setup::Recipe, Sent, Setup};

/// A Computation Graph in the memory of a test.
///
/// [`TestGraph::core`] is the instance of DrasiLib, so a test asks and changes what a host
/// does.
pub struct TestGraph {
    recipe: Recipe,
    first: Process,
    is_started: AtomicBool,
    restarts: Mutex<()>,
}

/// An instance of DrasiLib, and the one that took its place at a [`TestGraph::restart`]. Each
/// stays until the test ends, so a test can hold [`TestGraph::core`].
struct Process {
    core: DrasiLib,
    next: OnceLock<Box<Process>>,
}

impl From<DrasiLib> for Process {
    fn from(core: DrasiLib) -> Self {
        let next = OnceLock::new();
        Self { core, next }
    }
}

impl TestGraph {
    /// A graph with one component, named [`UNDER_TEST`](crate::UNDER_TEST): a test source on
    /// each of its IN ports and a test reaction on each of its OUT ports, which have the names
    /// of the ports.
    pub fn of<C: Component>(settings: Value) -> Setup {
        Setup::of::<C>(settings)
    }

    /// A graph from a definition, whose components can be test components (see the
    /// [documentation of the crate](crate)). [`Setup::with_component`] gives the types of
    /// the others.
    pub fn from_yaml(definition: impl Into<String>) -> Setup {
        Setup::from_yaml(definition.into())
    }

    pub(crate) async fn new(recipe: Recipe) -> Result<Self> {
        Ok(Self {
            first: recipe.builds().await?.into(),
            recipe,
            is_started: AtomicBool::new(false),
            restarts: Mutex::default(),
        })
    }

    /// The present process.
    fn process(&self) -> &Process {
        let mut process = &self.first;
        while let Some(next) = process.next.get() {
            process = next;
        }
        process
    }

    /// Starts a graph that is [not started](Setup::not_started), and waits until it is
    /// settled. The graph stays as it is after an error.
    ///
    /// # Errors
    ///
    /// Returns what needs fixing when a component does not run, and the errors of
    /// [`TestGraph::settled`].
    pub async fn start(&self) -> Result<()> {
        self.is_started.store(true, SeqCst);
        let starts = async { Ok(self.core().start().await?) };
        let started = self.unless_it_crashes(starts).await;
        self.settled().await?;
        let causes = self.core().needs_fixing().await?;
        if !causes.is_empty() {
            let causes: Vec<_> = causes.iter().map(ToString::to_string).collect();
            let causes = causes.join("; ");
            return Err(Error::permanent(format!(
                "the graph needs fixing: {causes}"
            )));
        }
        started
    }

    /// Ends the instance of a [logged graph](Setup::logged) and begins a new one, as the next
    /// process of a host does: on the same configuration and the same log, with the types and
    /// the functions of the [`Setup`]. It is started if the one before it was, and has settled
    /// then. The scripts and what the test components have received go on. So does the Graph
    /// Time, which can be some milliseconds later after each restart.
    ///
    /// When the store has crashed ([`Script::crash_at_write`], [`Script::crash_after_write`]),
    /// or crashes while the old instance ends, that one ends as in a crash: nothing of it is
    /// stored any more, and the new one goes on from what the store has. The old objects get
    /// their hooks also after a crash, so a test does not show what a component loses that it
    /// does only in `stop` or `dispose`.
    ///
    /// # Errors
    ///
    /// Returns an error for a memory graph, which keeps nothing, and those of
    /// [`TestGraph::start`]. When the shutdown of the old instance fails, and no crash is the
    /// cause, its error comes back too, and the new instance has begun.
    pub async fn restart(&self) -> Result<()> {
        let Some(log) = &self.recipe.log else {
            return Err(Error::permanent(
                "a memory graph keeps nothing for the next process: build the graph with `.logged()`",
            ));
        };
        let _one_at_a_time = self.restarts.lock().await;
        let old = self.process();
        let disk = self.script(&log.store);
        // After a crash, neither the log nor the configuration takes anything before the next
        // process begins. So that comes only when nothing of the old instance works any more.
        let ended = old.core.shutdown().await.result;
        let has_crashed = disk.crashed();
        log.configuration.ends_the_process();
        disk.restart();
        let next = self.recipe.builds().await?;
        old.next.get_or_init(|| Box::new(next.into()));
        if self.is_started.load(SeqCst) {
            self.start().await?;
        }
        if !has_crashed {
            ended?;
        }
        Ok(())
    }

    /// Sends one record from the port `out` of the test source `source`. For another port,
    /// or a push with state, there is the [`Script`] of the source.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the graph, and an error for a component that is not there or
    /// is no test source.
    pub async fn send(&self, source: &str, changes: impl Into<Changes>) -> Result<()> {
        let component = self.core().component(source).await?;
        if !is_test_source(&component) {
            return Err(Error::permanent(format!("`{source}` is no test source")));
        }
        if component.state != LifecycleState::Running {
            return Err(PushError::NotRunning.into());
        }
        let script = self.script(source);
        self.unless_it_crashes(script.wait_run()).await?;
        Ok(script.push("out", changes).await?)
    }

    /// The changes that the test component `reaction` has received so far, in order, with
    /// those of its starting data. In a graph of [`TestGraph::of`] that is what the component
    /// under test sent from the OUT port with this name. Wait with [`TestGraph::settled`] or
    /// [`TestGraph::wait_for`] first.
    ///
    /// # Panics
    ///
    /// Panics when the graph has no component with this name and never had one.
    // A test that misspells a name must not see an empty list.
    #[allow(clippy::panic)]
    #[track_caller]
    pub fn sent(&self, reaction: &str) -> Sent {
        let script = self.script(reaction);
        if script.count(Hook::Build) == 0 {
            let names = self.names();
            if !names.iter().any(|name| name == reaction) {
                let names = names.join("`, `");
                panic!("the graph has no component `{reaction}`; it has `{names}`");
            }
        }
        Sent::new(script.received())
    }

    /// Waits until the test component `reaction` has processed this many records: for a
    /// source that never pauses, under which the graph is never settled.
    ///
    /// # Errors
    ///
    /// Returns an error with the calls on every test component after [`WAIT`], and one at once
    /// when the store of the log has crashed.
    pub async fn wait_for(&self, reaction: &str, records: usize) -> Result<()> {
        let script = self.script(reaction);
        self.unless_it_crashes(script.wait_records(records)).await
    }

    /// Waits until the graph has nothing more to do: each change of it is carried out, each
    /// record is processed by every component that can process it, and each notice that is
    /// due has come.
    ///
    /// Nothing waits for a component that is Stopped, Failed or waits for another one, or
    /// for what is due at a later Graph Time.
    ///
    /// # Errors
    ///
    /// Returns an error that says who still works after [`WAIT`], and one at once when the
    /// instance is shut down or the store of the log has crashed.
    pub async fn settled(&self) -> Result<()> {
        let rests = self.unless_it_crashes(self.comes_to_rest());
        match timeout(WAIT, rests).await {
            Ok(rests) => rests,
            Err(_) => {
                let who = self.who_works().await?;
                Err(Error::permanent(format!(
                    "the graph still works after {WAIT:?}: {who}"
                )))
            }
        }
    }

    /// Does this work, and ends it when the store of the log has crashed: nothing goes on then.
    async fn unless_it_crashes<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let Some(log) = &self.recipe.log else {
            return work.await;
        };
        let disk = self.script(&log.store);
        select! {
            biased;
            done = work => done,
            Ok(()) = disk.wait_crash() => Err(Error::permanent(format!(
                "the store `{}` has crashed, and nothing goes on before `restart`",
                log.store
            ))),
        }
    }

    fn has_crashed(&self) -> bool {
        let log = self.recipe.log.as_ref();
        log.is_some_and(|log| self.script(&log.store).crashed())
    }

    async fn comes_to_rest(&self) -> Result<()> {
        loop {
            let core = self.core();
            let revision = core.configuration()?.revision;
            core.settled(revision).await?;
            core.idle().await?;
            // The `run` of a source begins a moment after the source is Running.
            let mut runs = true;
            for component in core.components(ComponentFilter::all()).await? {
                let script = self.script(&component.name);
                let is_running = component.state == LifecycleState::Running;
                if is_running && is_test_source(&component) && !script.has_begun_to_run() {
                    script.wait_run().await?;
                    runs = false;
                }
            }
            if runs && core.configuration()?.revision == revision {
                return match self.has_crashed() {
                    // The graph rests too while it waits for its store.
                    true => pending().await,
                    false => Ok(()),
                };
            }
        }
    }

    /// For a person who asks why the graph is not settled.
    async fn who_works(&self) -> Result<String> {
        let mut who = Vec::new();
        for component in self.core().components(ComponentFilter::all()).await? {
            let name = &component.name;
            let state = component.state;
            let rests = matches!(
                state,
                LifecycleState::Running
                    | LifecycleState::Stopped
                    | LifecycleState::Failed
                    | LifecycleState::Blocked
                    | LifecycleState::Pending
                    | LifecycleState::CreationFailed
            );
            if !rests {
                who.push(format!("`{name}` is {state:?}"));
            }
            for reader in component.readers {
                let (reader, behind) = (&reader, reader.behind);
                let works = matches!(reader.activity, Activity::Processing | Activity::Loading);
                if works && (behind > 0 || reader.activity == Activity::Loading) {
                    who.push(format!(
                        "`{}` is {} and has {behind} records of `{name}` to process",
                        reader.name, reader.activity
                    ));
                }
            }
        }
        if who.is_empty() {
            who.push("no component has a record to process now, so the work goes on and on".into());
        }
        Ok(who.join("; "))
    }

    /// The script of the test component with this name. It can be written before the
    /// component is there.
    pub fn script(&self, component: &str) -> Script {
        self.recipe.scripts.script(component)
    }

    /// The instance of DrasiLib, to ask and to change what a host does. After a
    /// [`TestGraph::restart`] it is another one.
    pub fn core(&self) -> &DrasiLib {
        &self.process().core
    }

    /// Moves the Graph Time forward to `time`. It begins at
    /// [`BEGINNING`](crate::BEGINNING). What is due then begins at once, and
    /// [`TestGraph::settled`] waits for it.
    ///
    /// # Errors
    ///
    /// Refuses a time before the present one: the Graph Time never goes back (Rule C8).
    pub async fn set_graph_time(&self, time: GraphTime) -> Result<()> {
        self.recipe.clock.set(time)?;
        self.wakes().await
    }

    /// Moves the Graph Time forward by this long, as [`TestGraph::set_graph_time`] does.
    ///
    /// # Errors
    ///
    /// Returns an error when the instance is shut down.
    pub async fn advance(&self, by: Duration) -> Result<()> {
        self.recipe.clock.advance(by);
        self.wakes().await
    }

    /// One look at the graph wakes each component whose time has come.
    async fn wakes(&self) -> Result<()> {
        select! {
            biased;
            looked = self.core().idle() => Ok(looked?),
            () = ready(()) => Ok(()),
        }
    }

    fn names(&self) -> Vec<String> {
        let metrics = self.core().progress_metrics().unwrap_or_default();
        let names: BTreeSet<_> = metrics.into_iter().map(|of| of.name).collect();
        names.into_iter().collect()
    }
}

fn is_test_source(component: &ComponentInfo) -> bool {
    let kind = ComponentType::of::<ScriptedSource>();
    let kind = kind.as_ref().map(|it| it.kind().as_str().to_owned());
    component.kind.is_some() && component.kind == kind.ok()
}

impl fmt::Debug for TestGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.names();
        f.debug_struct("TestGraph")
            .field("components", &names)
            .finish()
    }
}
