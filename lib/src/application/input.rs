// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{future::pending, sync::Arc};

use drasi_contracts::{contract::prelude::*, sync::MutexExt as _};
use tokio::sync::watch;

use super::{only_drasi_lib, Builds, NoSettings, Program};

const OUT: &str = "out";

/// The program's hand on one of its inputs ([`crate::DrasiLib::input`]).
///
/// ```no_run
/// use drasi_lib::{contract::{Change, Node}, DrasiLib, Entry};
///
/// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
/// core.add_source("orders", Entry::program_input()).await?;
/// core.start_component("orders").await?;
/// let orders = core.input("orders")?;
/// let order = Node::new("Order", "7").set("total", 150);
/// orders.send(Change::insert(order)).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct ProgramInput {
    id: ComponentId,
    program: Program,
}

impl std::fmt::Debug for ProgramInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "ProgramInput({})", self.id)
    }
}

impl ProgramInput {
    pub(crate) fn new(id: ComponentId, program: Program) -> Self {
        Self { id, program }
    }

    /// Sends changes that have one cause, as one record. When it returns, the graph has
    /// the record, and it never waits for a reader.
    ///
    /// A reader that has not begun yet never sees what is sent now, because this input gives no
    /// starting data. So a program that sends right after [`DrasiLib::start`] waits for
    /// [`DrasiLib::idle`] first.
    ///
    /// [`DrasiLib::start`]: crate::DrasiLib::start
    /// [`DrasiLib::idle`]: crate::DrasiLib::idle
    ///
    /// # Errors
    ///
    /// Returns why the graph refused it, and keeps nothing of it:
    /// [`PushError::NotRunning`] when the input does not run, and
    /// [`PushError::SwitchedOff`] when its switch is off.
    pub async fn send(&self, changes: impl Into<Changes>) -> Result<(), PushError> {
        let changes = changes.into();
        let gate = self.program.0.inputs.lock_recover().get(&self.id).cloned();
        let gate = gate.ok_or(PushError::NotRunning)?;
        // The graph has started it, and its `run` is about to begin.
        let mut way = gate.subscribe();
        let out = match way
            .wait_for(|way| !matches!(way, Way::Opens))
            .await
            .as_deref()
        {
            Ok(Way::Open(out)) => out.clone(),
            _ => return Err(PushError::NotRunning),
        };
        out.push(OUT, changes).await
    }
}

/// Where the changes of the program go.
#[derive(Default)]
pub(super) enum Way {
    #[default]
    Closed,
    Opens,
    Open(Outputs),
}

pub(super) type Gate = watch::Sender<Way>;

/// The source that sends what the program gives it: `drasi.source/application`.
pub(super) struct Input {
    id: ComponentId,
    program: Program,
    gate: Arc<Gate>,
}

impl Input {
    fn opens(&self) {
        self.gate.send_replace(Way::Opens);
        let mut inputs = self.program.0.inputs.lock_recover();
        inputs.insert(self.id.clone(), self.gate.clone());
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let mut inputs = self.program.0.inputs.lock_recover();
        // A new object of the component can have its place already.
        if matches!(inputs.get(&self.id), Some(gate) if Arc::ptr_eq(gate, &self.gate)) {
            inputs.remove(&self.id);
        }
    }
}

/// Closes the gate at the end of `run`.
struct Closes<'a>(&'a Gate);

impl Drop for Closes<'_> {
    fn drop(&mut self) {
        self.0.send_replace(Way::Closed);
    }
}

#[component("drasi/application")]
impl Source for Input {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output(OUT);
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        only_drasi_lib()
    }

    async fn start(&mut self) -> Result<()> {
        self.opens();
        Ok(())
    }

    async fn resume(&mut self) -> Result<()> {
        self.opens();
        Ok(())
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.gate.send_replace(Way::Closed);
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let _closes = Closes(&self.gate);
        self.gate.send_replace(Way::Open(out.clone()));
        pending().await
    }
}

/// Builds the inputs of the program.
pub(super) struct Inputs(pub(super) Program);

impl Builds for Inputs {
    fn build(
        &self,
        _: &serde_json::Value,
        build: &Build,
        _: StateView,
    ) -> Result<drasi_contracts::contract::ComponentObject> {
        let input = Input {
            id: build.component_id.clone(),
            program: self.0.clone(),
            gate: Arc::default(),
        };
        Ok(input.into_object())
    }
}
