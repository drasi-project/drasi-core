// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P5, G6: what a component reads is removed and added again. The component waits meanwhile,
//! and goes on with the same object. Through the public API of DrasiLib only.

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::Problem,
    DrasiLib,
};
use drasi_scripted_components::{Hook, Script, ScriptedBootstrapProvider, Scripts};

use crate::real_query::{builder, in_time, lines, order, push, settled, waits, BIG_ORDERS};

const HISTORY: &str = "
version: 1
bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
";

fn big_orders(bootstrap: &str) -> String {
    format!(
        "
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{BIG_ORDERS}' }}
    {bootstrap}
    inputs: [orders]
"
    )
}

/// `orders`, `big-orders` and `email`.
fn line(bootstrap: &str) -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
{}
reactions:
  email: {{ kind: test.reaction/scripted, inputs: [big-orders] }}
",
        big_orders(bootstrap)
    )
}

/// The line, whose `big-orders` starts from `history`.
fn from_history() -> String {
    line("bootstrap: { provider: history }") + &HISTORY.replace("version: 1\n", "")
}

async fn runs(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, definition)
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

async fn adds(core: &DrasiLib, part: &str) -> anyhow::Result<()> {
    let part = GraphDefinition::from_yaml(part)?;
    core.apply(Request::merge(part)).await?;
    settled(core).await
}

async fn removes(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    core.remove_component(name).await?;
    settled(core).await
}

/// `reader` is Blocked, and the one thing that needs fixing is `gone`.
async fn waits_for(core: &DrasiLib, reader: &str, gone: &str) -> anyhow::Result<()> {
    let causes = core.needs_fixing().await?;
    let state = core.component(reader).await?.state;
    assert_eq!(state, LifecycleState::Blocked, "{causes:?}");
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, gone);
    assert_eq!(causes[0].problem, Problem::NotInGraph);
    Ok(())
}

async fn all_run(core: &DrasiLib) -> anyhow::Result<()> {
    assert_eq!(core.needs_fixing().await?, []);
    for name in ["orders", "big-orders", "email"] {
        let state = core.component(name).await?.state;
        assert_eq!(state, LifecycleState::Running, "{name}");
    }
    Ok(())
}

fn has_its_first_object(script: &Script, starts: usize) {
    let name = script.component();
    assert_eq!(script.objects().len(), 1, "{name}");
    assert_eq!(script.count(Hook::Initialize), 1, "{name}");
    assert_eq!(script.count(Hook::Dispose), 0, "{name}");
    assert_eq!(script.count(Hook::Start), starts, "{name}");
}

/// P5, B6: `email` keeps its object, waits while `big-orders` is away, and restarts
/// completely when it is back.
#[tokio::test]
async fn p5_g6_b6_a_reader_keeps_its_object_when_its_producer_is_added_again() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    orders.present_state([Change::insert(order("7", 150))]);
    let core = runs(&scripts, &line("")).await?;
    push(&orders, Change::insert(order("9", 200))).await?;
    waits(&email, 2).await?;
    for times in 1..3 {
        removes(&core, "big-orders").await?;
        waits_for(&core, "email", "big-orders").await?;
        let before = lines(&email).len();
        adds(&core, &format!("version: 1{}", big_orders(""))).await?;
        all_run(&core).await?;
        has_its_first_object(&email, times + 1);
        // It has the rows of now as its starting data, and then the changes.
        let id = format!("1{times}");
        push(&orders, Change::insert(order(&id, 300))).await?;
        in_time("the new row", async {
            while lines(&email).len() < before + 2 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let expected = [
            r#"+ {"id":"7","total":150}"#.to_owned(),
            format!(r#"+ {{"id":"{id}","total":300}}"#),
        ];
        assert_eq!(lines(&email)[before..], expected);
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// K2, P5, G6: a provider is no sender, so nothing begins again. `big-orders` goes on from
/// where it was, and `email` sees nothing.
#[tokio::test]
async fn p5_k2_g6_a_query_goes_on_when_its_provider_is_added_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let history = scripts.script("history");
    history.provide([Change::insert(order("7", 150))]);
    let core = runs(&scripts, &from_history()).await?;
    push(&orders, Change::insert(order("9", 200))).await?;
    waits(&email, 2).await?;
    removes(&core, "history").await?;
    waits_for(&core, "big-orders", "history").await?;
    let state = core.component("email").await?.state;
    assert_eq!(state, LifecycleState::Running);
    // It is done when `big-orders` runs again (G6).
    push(&orders, Change::insert(order("10", 300))).await?;
    adds(&core, HISTORY).await?;
    all_run(&core).await?;
    push(&orders, Change::update(order("9", 1))).await?;
    waits(&email, 4).await?;
    in_time("the stop", core.stop()).await?;
    let expected = [
        r#"+ {"id":"7","total":150}"#,
        r#"+ {"id":"9","total":200}"#,
        r#"+ {"id":"10","total":300}"#,
        r#"- {"id":"9","total":200}"#,
    ];
    assert_eq!(lines(&email), expected);
    assert_eq!(history.count(Hook::Provide), 1);
    has_its_first_object(&email, 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `history` leaves while `audit`, which starts from it, starts for the first time. It is
/// stopped and Blocked (P5), and starts from `history` when that is back, with its object.
#[tokio::test]
async fn p5_a_provider_leaves_at_the_first_start_of_its_reader() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, audit) = (scripts.script("orders"), scripts.script("audit"));
    scripts
        .script("history")
        .provide([Change::insert(order("7", 150))]);
    let definition = "
version: 1
sources:
  orders: { kind: test.source/scripted }
bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
reactions:
  audit:
    kind: test.reaction/scripted
    bootstrap: { provider: history }
    inputs: [orders]
";
    let starts = audit.hold(Hook::Start);
    let core = builder(&scripts, definition)
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    let begun = async {
        let entered = in_time("the start of `audit`", starts.entered()).await;
        entered.map_err(anyhow::Error::msg)?;
        let removes = std::future::IntoFuture::into_future(core.remove_component("history"));
        tokio::pin!(removes);
        // The request is there before `start` returns.
        let early = futures::poll!(removes.as_mut());
        assert!(early.is_pending());
        starts.release();
        in_time("the removal", removes).await?;
        anyhow::Ok(())
    };
    let (started, removed) = tokio::join!(in_time("the start", core.start()), begun);
    drop(started);
    removed?;
    settled(&core).await?;
    waits_for(&core, "audit", "history").await?;
    adds(&core, HISTORY).await?;
    assert_eq!(core.needs_fixing().await?, []);
    let state = core.component("audit").await?.state;
    assert_eq!(state, LifecycleState::Running);
    // It takes its place at `orders` when it has all of its data (B3).
    waits(&audit, 1).await?;
    push(&orders, Change::insert(order("9", 200))).await?;
    waits(&audit, 2).await?;
    in_time("the stop", core.stop()).await?;
    let received = audit.received();
    let ids: Vec<_> = received.iter().map(Change::id).collect();
    assert_eq!(ids.last(), Some(&"9"), "{ids:?}");
    assert_eq!(audit.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
