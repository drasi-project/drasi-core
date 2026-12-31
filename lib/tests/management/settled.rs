// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What Settled says to a host that pushes (P12, B1, G1): the data flow has
//! followed the states, so one order that is pushed after it reaches `email`.

use std::time::Duration;

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    management::Request,
    status::ChangeStatus,
    DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts};

use super::real_query::{builder, definition, in_time, lines, order, push, settled, BIG_ORDERS};
use super::stores::{on_disk, stored, STORE};

const ROUNDS: usize = 50;

/// Pushes one order, and returns whether it came to `email` once.
async fn one_order_arrives(core: &DrasiLib, scripts: &Scripts) -> anyhow::Result<bool> {
    settled(core).await?;
    push(&scripts.script("orders"), Change::insert(order("7", 150))).await?;
    let email = scripts.script("email");
    let arrives = async {
        while lines(&email).is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let arrived = tokio::time::timeout(Duration::from_secs(2), arrives).await;
    in_time("the shutdown", core.shutdown()).await.result?;
    if arrived.is_ok() {
        assert_eq!(lines(&email), [r#"+ {"id":"7","total":150}"#]);
    }
    Ok(arrived.is_ok())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p12_b1_an_order_after_settled_arrives_after_a_start() -> anyhow::Result<()> {
    let mut lost = Vec::new();
    for round in 0..ROUNDS {
        let scripts = Scripts::new();
        let core = builder(&scripts, &definition(BIG_ORDERS)).build().await?;
        in_time("the start", core.start()).await?;
        if !one_order_arrives(&core, &scripts).await? {
            lost.push(round);
        }
    }
    assert!(lost.is_empty(), "lost in {} rounds: {lost:?}", lost.len());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p12_b1_an_order_after_settled_arrives_when_the_store_came_late() -> anyhow::Result<()> {
    let mut lost = Vec::new();
    for round in 0..ROUNDS {
        let folder = tempfile::tempdir()?;
        let scripts = Scripts::new();
        let core = builder(&scripts, &stored(BIG_ORDERS))
            .with_state_store("disk", on_disk(folder.path(), true)?);
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        let store = GraphDefinition::from_yaml(&format!("version: 1\n{STORE}"))?;
        core.apply(Request::merge(store)).await?;
        if !one_order_arrives(&core, &scripts).await? {
            lost.push(round);
        }
    }
    assert!(lost.is_empty(), "lost in {} rounds: {lost:?}", lost.len());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p12_b1_an_order_after_settled_arrives_at_a_query_added_by_a_merge() -> anyhow::Result<()> {
    let mut lost = Vec::new();
    for round in 0..ROUNDS {
        let scripts = Scripts::new();
        let whole = GraphDefinition::from_yaml(&definition(BIG_ORDERS))?;
        let alone = "version: 1\nsources: { orders: { kind: test.source/scripted } }";
        let core = builder(&scripts, alone).build().await?;
        in_time("the start", core.start()).await?;
        core.apply(Request::merge(whole)).await?;
        if !one_order_arrives(&core, &scripts).await? {
            lost.push(round);
        }
    }
    assert!(lost.is_empty(), "lost in {} rounds: {lost:?}", lost.len());
    Ok(())
}

/// A component that waits for its `start` gets no data before the hook has returned, so
/// the graph is not Settled.
#[tokio::test]
async fn p12_g1_the_graph_is_changing_until_a_start_has_returned() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let whole = definition(BIG_ORDERS);
    let core = builder(&scripts, &whole).build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    let start = scripts.script("audit").hold(Hook::Start);
    let audit = "version: 1
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
    core.apply(Request::merge(GraphDefinition::from_yaml(audit)?))
        .await?;
    start.entered().await.map_err(anyhow::Error::msg)?;
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    start.release();
    assert!(one_order_arrives(&core, &scripts).await?);
    Ok(())
}
