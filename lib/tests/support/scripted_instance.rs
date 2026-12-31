// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An instance of the scripted components of `drasi-scripted-components`, for the test
//! programs that follow the life of a component through the public API of DrasiLib.
//!
//! The running example is the source `orders`, the continuous model `big-orders` that
//! reads it, and the reaction `email` that reads the model.

use std::{future::Future, time::Duration};

use drasi_contracts::contract::{prelude::*, Data, StopMode};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::LifecycleState;
use drasi_lib::{DrasiError, DrasiLib, DrasiLibBuilder};
use drasi_scripted_components::{Gate, Hook, Script, Scripts, With};

pub const DEFINITION: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// `orders` alone, which is started by a request only.
pub const ONLY_ORDERS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted, autoStart: false }
";

pub const ALL: [&str; 3] = ["orders", "big-orders", "email"];

/// The hooks of a component that has started once.
pub const STARTED: [Hook; 3] = [Hook::Build, Hook::Initialize, Hook::Start];

/// A builder with the scripted types, for the instance of `scripts`.
pub fn builder(scripts: &Scripts, definition: &str) -> DrasiLibBuilder {
    super::definition::builder(definition).with_id(scripts.instance().as_str())
}

/// An instance that is built and started, with every change settled.
pub async fn started(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, definition).build().await?;
    core.start().await?;
    settle(&core).await?;
    Ok(core)
}

/// The start of the instance answers that these components, and no others, did not start.
pub async fn starts_without(core: &DrasiLib, names: &[&str]) {
    match core.start().await {
        Err(DrasiError::PartialStart { failed, .. }) => assert_eq!(failed, names),
        other => panic!("a start without {names:?}: {other:?}"),
    }
}

pub fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

/// Waits until the graph has carried out the accepted configuration.
pub async fn settle(core: &DrasiLib) -> anyhow::Result<()> {
    let revision = core.configuration()?.revision;
    in_time("the change", core.settled(revision)).await?;
    Ok(())
}

pub async fn state(core: &DrasiLib, name: &str) -> anyhow::Result<LifecycleState> {
    Ok(core.component(name).await?.state)
}

/// The hooks of a component, without the object that each was called on.
pub fn hooks(script: &Script) -> Vec<Hook> {
    script.hooks().into_iter().map(|(hook, _)| hook).collect()
}

/// What each `dispose` was told about the data.
pub fn disposed_with(script: &Script) -> Vec<Data> {
    let calls = script.calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Dispose(data) => Some(data),
            _ => None,
        })
        .collect()
}

/// The mode that each `stop` was told.
pub fn stopped_with(script: &Script) -> Vec<StopMode> {
    let calls = script.calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Stop(mode) => Some(mode),
            _ => None,
        })
        .collect()
}

/// The epoch and the number of each record that came through this IN port of the component,
/// without its starting data.
pub fn numbers(script: &Script, port: &str) -> Vec<(u64, u64)> {
    let records = script.records().into_iter();
    let live = records.filter(|record| record.port() == port && !record.is_starting_data());
    live.map(|record| record.id().position())
        .map(|position| (position.epoch(), position.number()))
        .collect()
}

/// `orders` gets this order from outside, and pushes it.
pub async fn push(orders: &Script, number: usize) -> anyhow::Result<()> {
    let order = Change::insert(Node::new("Order", number.to_string()));
    let pushed = orders.push("out", order).await;
    pushed.map(drop).map_err(anyhow::Error::msg)
}

pub async fn entered(gate: &Gate) -> anyhow::Result<()> {
    gate.entered().await.map_err(anyhow::Error::msg)
}

pub async fn called(script: &Script, hook: Hook, times: usize) -> anyhow::Result<()> {
    let waited = script.wait_count(hook, times).await;
    waited.map_err(anyhow::Error::msg)
}

/// A graph that hangs fails its test, and does not hold the run.
pub async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let waited = tokio::time::timeout(Duration::from_secs(30), work).await;
    waited.unwrap_or_else(|_| panic!("{what} did not end"))
}
