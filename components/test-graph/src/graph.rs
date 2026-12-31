// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeSet, fmt, future::ready, time::Duration};

use drasi_contracts::contract::{
    Activity, Changes, Component, ComponentType, Error, GraphTime, PushError, Result,
};
use drasi_lib::{
    graph::LifecycleState,
    status::{ComponentFilter, ComponentInfo},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, ScriptedSource, Scripts, WAIT};
use serde_json::Value;
use tokio::time::timeout;

use crate::{clock::TestClock, Sent, Setup};

/// A Computation Graph in the memory of a test.
///
/// [`TestGraph::core`] is the instance of DrasiLib, so a test asks and changes what a host
/// does.
pub struct TestGraph {
    core: DrasiLib,
    scripts: Scripts,
    clock: TestClock,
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

    pub(crate) fn new(core: DrasiLib, scripts: Scripts, clock: TestClock) -> Self {
        Self {
            core,
            scripts,
            clock,
        }
    }

    /// Starts a graph that is [not started](Setup::not_started), and waits until it is
    /// settled. The graph stays as it is after an error.
    ///
    /// # Errors
    ///
    /// Returns what needs fixing when a component does not run.
    pub async fn start(&self) -> Result<()> {
        let started = self.core.start().await;
        self.settled().await?;
        let causes = self.core.needs_fixing().await?;
        if !causes.is_empty() {
            let causes: Vec<_> = causes.iter().map(ToString::to_string).collect();
            let causes = causes.join("; ");
            return Err(Error::permanent(format!(
                "the graph needs fixing: {causes}"
            )));
        }
        Ok(started?)
    }

    /// Sends one record from the port `out` of the test source `source`. For another port,
    /// or a push with state, there is the [`Script`] of the source.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the graph, and an error for a component that is not there or
    /// is no test source.
    pub async fn send(&self, source: &str, changes: impl Into<Changes>) -> Result<()> {
        let component = self.core.component(source).await?;
        if !is_test_source(&component) {
            return Err(Error::permanent(format!("`{source}` is no test source")));
        }
        if component.state != LifecycleState::Running {
            return Err(PushError::NotRunning.into());
        }
        let script = self.script(source);
        script.wait_run().await?;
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
    /// Returns an error with the calls on every test component after [`WAIT`].
    pub async fn wait_for(&self, reaction: &str, records: usize) -> Result<()> {
        self.script(reaction).wait_records(records).await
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
    /// Returns an error that says who still works after [`WAIT`], and when the instance is
    /// shut down.
    pub async fn settled(&self) -> Result<()> {
        match timeout(WAIT, self.comes_to_rest()).await {
            Ok(rests) => rests,
            Err(_) => {
                let who = self.who_works().await?;
                Err(Error::permanent(format!(
                    "the graph still works after {WAIT:?}: {who}"
                )))
            }
        }
    }

    async fn comes_to_rest(&self) -> Result<()> {
        loop {
            let revision = self.core.configuration()?.revision;
            self.core.settled(revision).await?;
            self.core.idle().await?;
            // The `run` of a source begins a moment after the source is Running.
            let mut runs = true;
            for component in self.core.components(ComponentFilter::all()).await? {
                let script = self.script(&component.name);
                let is_running = component.state == LifecycleState::Running;
                if is_running && is_test_source(&component) && !script.has_begun_to_run() {
                    script.wait_run().await?;
                    runs = false;
                }
            }
            if runs && self.core.configuration()?.revision == revision {
                return Ok(());
            }
        }
    }

    /// For a person who asks why the graph is not settled.
    async fn who_works(&self) -> Result<String> {
        let mut who = Vec::new();
        for component in self.core.components(ComponentFilter::all()).await? {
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
        self.scripts.script(component)
    }

    /// The instance of DrasiLib, to ask and to change what a host does.
    pub fn core(&self) -> &DrasiLib {
        &self.core
    }

    /// Moves the Graph Time forward to `time`. It begins at
    /// [`BEGINNING`](crate::BEGINNING). What is due then begins at once, and
    /// [`TestGraph::settled`] waits for it.
    ///
    /// # Errors
    ///
    /// Refuses a time before the present one: the Graph Time never goes back (Rule C8).
    pub async fn set_graph_time(&self, time: GraphTime) -> Result<()> {
        self.clock.set(time)?;
        self.wakes().await
    }

    /// Moves the Graph Time forward by this long, as [`TestGraph::set_graph_time`] does.
    ///
    /// # Errors
    ///
    /// Returns an error when the instance is shut down.
    pub async fn advance(&self, by: Duration) -> Result<()> {
        self.clock.advance(by);
        self.wakes().await
    }

    /// One look at the graph wakes each component whose time has come.
    async fn wakes(&self) -> Result<()> {
        tokio::select! {
            biased;
            looked = self.core.idle() => Ok(looked?),
            () = ready(()) => Ok(()),
        }
    }

    fn names(&self) -> Vec<String> {
        let metrics = self.core.progress_metrics().unwrap_or_default();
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
