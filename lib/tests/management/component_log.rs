// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the graph writes in the log of a component when something goes wrong with it or it
//! waits. Through the public API of DrasiLib only.

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::LogSelector,
    DrasiError, DrasiLib, LogLevel, LogMessage,
};
use drasi_scripted_components::{Hook, Script, Scripts};
use futures::{FutureExt, StreamExt};

use crate::{
    real_query::{builder, in_time, order, push, settled, waits},
    stores,
    support::{scripted_instance, wait_status},
};

/// `email` and `audit` read `orders`, whose buffer has room for two records.
const TWO_READERS: &str = "
version: 1
sources:
  orders:
    kind: test.source/scripted
    ports: { out: { buffer: 2 } }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

async fn runs(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, TWO_READERS).build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    for name in ["orders", "email", "audit"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    Ok(core)
}

async fn sends(orders: &Script, audit: &Script, ids: &[&str]) -> anyhow::Result<()> {
    for id in ids {
        let before = audit.received().len();
        push(orders, Change::insert(order(id, 10))).await?;
        waits(audit, before + 1).await?;
    }
    Ok(())
}

/// Waits for a line of `name` with this text.
pub(super) async fn line(core: &DrasiLib, name: &str, text: &str) -> anyhow::Result<LogMessage> {
    let mut log = Box::pin(core.logs(LogSelector::Component(name.to_owned())).await?);
    let found = async {
        while let Some(line) = log.next().await {
            if line.message.contains(text) {
                return Some(line);
            }
        }
        None
    };
    let found = in_time(&format!("a line of {name} with {text}"), found).await;
    found.ok_or_else(|| anyhow::anyhow!("the log of {name} ended"))
}

/// The lines that `name` has now and that the graph wrote about a component.
async fn lines(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<(LogLevel, String)>> {
    // A thread keeps the lines. After this it has each one that was written before.
    drasi_lib::init_default_subscriber()?.flush().await?;
    let mut log = Box::pin(core.logs(LogSelector::Component(name.to_owned())).await?);
    let mut lines = Vec::new();
    while let Some(Some(line)) = log.next().now_or_never() {
        if line.message.starts_with('`') {
            lines.push((line.level, line.message));
        }
    }
    Ok(lines)
}

/// The log of `name` has `count` lines with this text, and no other component has one.
pub(super) async fn only_at(
    core: &DrasiLib,
    name: &str,
    text: &str,
    count: usize,
) -> anyhow::Result<()> {
    for component in core
        .components(drasi_lib::status::ComponentFilter::all())
        .await?
    {
        let its = lines(core, &component.name).await?;
        let with = its.iter().filter(|(_, line)| line.contains(text)).count();
        let expected = if component.name == name { count } else { 0 };
        assert_eq!(with, expected, "{}: {its:?}", component.name);
    }
    Ok(())
}

/// A failure that ends is an error, and the start that ends it has a line too.
#[tokio::test]
async fn a_failure_and_the_start_after_it_are_in_the_log() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let names = ["orders", "email", "audit"].map(|name| scripts.script(name));
    let [orders, email, audit] = &names;
    let core = runs(&scripts).await?;
    email.fail_step(1, Error::permanent("the receiver is offline"));
    sends(orders, audit, &["1"]).await?;
    let failed = line(&core, "email", "the receiver is offline").await?;
    assert_eq!(failed.level, LogLevel::Error);
    wait_status(&core, "email", LifecycleState::Failed).await;
    only_at(&core, "email", "the receiver is offline", 1).await?;

    core.start_component("email").await?;
    waits(email, 1).await?;
    let started = line(&core, "email", "is started again").await?;
    assert_eq!(started.level, LogLevel::Info);
    only_at(&core, "email", "is started again", 1).await?;
    assert_eq!(lines(&core, "email").await?.len(), 2);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The graph tries again by itself. Each failed try and each retry is a warning, and nothing
/// is an error.
#[tokio::test]
async fn a_retry_of_the_graph_is_in_the_log() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let names = ["orders", "email", "audit"].map(|name| scripts.script(name));
    let [orders, email, audit] = &names;
    let core = runs(&scripts).await?;
    email.fail_step(1, Error::retryable("no connection"));
    sends(orders, audit, &["1"]).await?;
    waits(email, 1).await?;
    settled(&core).await?;
    line(&core, "email", "is tried again").await?;
    only_at(&core, "email", "no connection", 1).await?;
    only_at(&core, "email", "is tried again", 1).await?;
    let all = lines(&core, "email").await?;
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(
        all.iter().all(|(level, _)| *level == LogLevel::Warn),
        "{all:?}"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// S7, S3, G9: `email` is slow, then loses its place, and a start begins it again.
#[tokio::test]
async fn s3_s7_g9_a_slow_reader_that_loses_its_place_is_in_the_log() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let names = ["orders", "email", "audit"].map(|name| scripts.script(name));
    let [orders, email, audit] = &names;
    let core = runs(&scripts).await?;
    let gate = email.hold_step();
    sends(orders, audit, &["1", "2"]).await?;
    let slow = line(&core, "email", "is slow").await?;
    assert_eq!(slow.level, LogLevel::Warn);
    assert!(slow.message.contains("from `orders`"), "{slow:?}");
    only_at(&core, "email", "lost its place", 0).await?;
    sends(orders, audit, &["3"]).await?;
    gate.release();
    let lost = line(&core, "email", "lost its place").await?;
    assert_eq!(lost.level, LogLevel::Error);
    assert!(lost.message.contains("from `orders`"), "{lost:?}");
    wait_status(&core, "email", LifecycleState::Failed).await;
    only_at(&core, "email", "is slow", 1).await?;
    only_at(&core, "email", "lost its place", 1).await?;

    core.start_component("email").await?;
    let started = line(&core, "email", "ends the error").await?;
    assert_eq!(started.level, LogLevel::Info);
    only_at(&core, "email", "ends the error", 1).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// S3, G9: `email` is stopped while it loses its place. The log has it at once, and again
/// when the first start ends in the error.
#[tokio::test]
async fn s3_g9_a_stopped_reader_that_loses_its_place_is_in_the_log() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let names = ["orders", "email", "audit"].map(|name| scripts.script(name));
    let [orders, _, audit] = &names;
    let core = runs(&scripts).await?;
    core.stop_component("email").await?;
    sends(orders, audit, &["1", "2", "3"]).await?;
    let lost = line(&core, "email", "while it did not run").await?;
    assert_eq!(lost.level, LogLevel::Error);
    assert!(lost.message.contains("from `orders`"), "{lost:?}");
    only_at(&core, "email", "lost its place", 1).await?;
    let refused = core.start_component("email").await;
    let failed = refused.expect_err("it lost its place");
    assert!(
        matches!(&failed, DrasiError::OperationFailed { operation, .. } if operation == "start"),
        "{failed:?}"
    );
    let why = failed.to_string();
    assert!(why.contains("too slow"), "{why}");
    line(&core, "email", "has failed").await?;
    only_at(&core, "email", "lost its place", 2).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// P13: a wait has one line with its cause when it begins.
#[tokio::test]
async fn p13_a_wait_is_in_the_log_when_it_begins() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = runs(&scripts).await?;
    assert_eq!(lines(&core, "email").await?, []);
    let more = "version: 1\nreactions:\n  sms: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }";
    core.apply(Request::merge(GraphDefinition::from_yaml(more)?))
        .await?;
    settled(&core).await?;
    let waits = line(&core, "sms", "waits for `big-orders`").await?;
    assert_eq!(waits.level, LogLevel::Info);
    only_at(&core, "sms", "waits for", 1).await?;

    core.remove_component("orders").await?;
    settled(&core).await?;
    for name in ["email", "audit"] {
        line(&core, name, "waits for `orders`").await?;
        assert_eq!(lines(&core, name).await?.len(), 1);
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

const WAITS: &str = "waits for the object of";
const WAITS_NO_MORE: &str = "waits for no object any more";

/// `email` reads `orders`, and `audit` reads `orders` and `returns`.
const TWO_SOURCES: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  returns: { kind: test.source/scripted }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
  audit:
    { kind: test.reaction/scripted, config: { inputs: [a, b] }, bootstrap: none,
      inputs: [{ from: orders, toPort: a }, { from: returns, toPort: b }] }
";

/// G10: the wait for two senders has one line when it begins and one when it ends, and
/// none when the first of the two is built. A stop ends it without a line.
#[tokio::test]
async fn g10_a_wait_for_the_object_of_a_sender_is_in_the_log() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    for name in ["orders", "returns"] {
        let failure = Error::permanent("no shop");
        scripts.script(name).fail_next(Hook::Initialize, failure);
    }
    let core = builder(&scripts, TWO_SOURCES).build().await?;
    let started = core.start().await;
    assert!(
        matches!(&started, Err(DrasiError::PartialStart { failed, .. }) if failed.len() == 2),
        "{started:?}"
    );
    settled(&core).await?;
    let begins = line(&core, "audit", WAITS).await?;
    assert_eq!(begins.level, LogLevel::Info);
    let both = ["`orders`", "`returns`"];
    assert!(
        both.iter().all(|name| begins.message.contains(name)),
        "{begins:?}"
    );

    core.retry_component("orders").await?;
    settled(&core).await?;
    let ends = line(&core, "email", WAITS_NO_MORE).await?;
    assert_eq!(ends.level, LogLevel::Info);
    assert_eq!(lines(&core, "email").await?.len(), 2);
    assert_eq!(lines(&core, "audit").await?.len(), 1);

    core.stop_component("audit").await?;
    settled(&core).await?;
    assert_eq!(lines(&core, "audit").await?.len(), 1);
    core.start_component("audit").await?;
    settled(&core).await?;
    line(&core, "audit", "waits for the object of `returns`,").await?;
    only_at(&core, "audit", "waits for the object of `returns`,", 1).await?;

    core.retry_component("returns").await?;
    settled(&core).await?;
    line(&core, "audit", WAITS_NO_MORE).await?;
    assert_eq!(lines(&core, "audit").await?.len(), 3);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// G10, G6: `audit` has its place and runs when `returns` loses its object. It waits only
/// when a new object of `orders` begins again and takes that place, also when it works on an
/// order at that moment.
#[tokio::test]
async fn g10_g6_a_wait_of_a_reader_that_runs_already_is_in_the_log() -> anyhow::Result<()> {
    // Another user of the identity provider of `returns` takes its object away before the new
    // one is built (P6). Another setting of `orders` gives it a new object that begins again.
    let with = |user: &str, setting: u32| {
        let text = TWO_SOURCES
            .replace(
                "  returns: { kind: test.source/scripted }",
                &format!(
                    "  desk: {{ kind: test.source/scripted }}
continuousModels:
  returns: {{ kind: test.continuous-model/scripted, bootstrap: none, inputs: [desk],
    identity: corp, config: {{ needs: [identity] }} }}
identityProviders:
  corp: {{ kind: drasi.identity-provider/test, config: {{ username: {user} }} }}"
                ),
            )
            .replace(
                "orders: { kind: test.source/scripted",
                &format!("orders: {{ kind: test.source/scripted, config: {{ setting: {setting} }}"),
            );
        GraphDefinition::from_yaml(&text)
    };
    for works in [false, true] {
        let scripts = Scripts::new();
        let names = ["orders", "returns", "audit", "email"].map(|name| scripts.script(name));
        let [orders, returns, audit, email] = &names;
        let core = scripted_instance::builder(&scripts, &with("one", 1)?.to_yaml())
            .with_plugins(&super::stores::with_identities()?);
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settled(&core).await?;
        let gate = works.then(|| audit.hold_step());
        push(orders, Change::insert(order("1", 10))).await?;
        waits(email, 1).await?;
        if let Some(gate) = &gate {
            in_time("the step", gate.entered())
                .await
                .map_err(anyhow::Error::msg)?;
        }
        returns.fail_next(Hook::Initialize, Error::permanent("no shop"));
        core.apply(with("two", 1)?).await?;
        settled(&core).await?;
        wait_status(&core, "returns", LifecycleState::CreationFailed).await;
        assert_eq!(lines(&core, "audit").await?, []);
        let info = core.component("audit").await?;
        assert!(info.waits_for_the_object_of.is_empty(), "{info:?}");

        core.apply(with("two", 2)?).await?;
        settled(&core).await?;
        assert_eq!(orders.objects().len(), 2);
        if let Some(gate) = &gate {
            gate.release();
        }
        in_time("the data", core.idle()).await?;
        line(&core, "audit", "waits for the object of `returns`,").await?;
        assert_eq!(lines(&core, "audit").await?.len(), 1, "works: {works}");
        let info = core.component("audit").await?;
        assert_eq!(info.state, LifecycleState::Running);
        assert_eq!(info.waits_for_the_object_of, ["returns"]);

        core.retry_component("returns").await?;
        settled(&core).await?;
        line(&core, "audit", WAITS_NO_MORE).await?;
        assert_eq!(lines(&core, "audit").await?.len(), 2, "works: {works}");
        only_at(&core, "audit", WAITS, 1).await?;
        only_at(&core, "audit", WAITS_NO_MORE, 1).await?;
        assert_eq!(audit.count(Hook::Start), 1);
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// G10, G6: another identity provider takes the object of `returns` away before the new one is
/// built, and its data stays for that one. When `orders` begins again, `audit` waits for the
/// object of `returns`: one line when that begins, and one when it ends.
#[tokio::test]
async fn g10_g6_a_wait_for_a_sender_whose_data_stays_is_in_the_log() -> anyhow::Result<()> {
    let with = |user: &str, setting: u32| {
        let orders = "orders: { kind: test.source/scripted";
        let returns = "returns: { kind: test.source/scripted";
        let needs = "identity: corp, config: { needs: [identity] }";
        let text = TWO_SOURCES
            .replace(
                orders,
                &format!("{orders}, config: {{ setting: {setting} }}"),
            )
            .replace(returns, &format!("{returns}, {needs}"));
        let corp = "corp: { kind: drasi.identity-provider/test,";
        GraphDefinition::from_yaml(&format!(
            "{text}identityProviders: {{ {corp} config: {{ username: {user} }} }} }}\n"
        ))
    };
    let scripts = Scripts::new();
    let core = builder(&scripts, &with("one", 1)?.to_yaml());
    let core = core.with_plugins(&stores::with_identities()?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    let failure = Error::permanent("no shop");
    scripts
        .script("returns")
        .fail_next(Hook::Initialize, failure);
    core.apply(with("another", 1)?).await?;
    settled(&core).await?;
    wait_status(&core, "returns", LifecycleState::CreationFailed).await;
    // `audit` has its place, and waits for nobody.
    assert_eq!(lines(&core, "audit").await?, []);

    core.apply(with("another", 2)?).await?;
    settled(&core).await?;
    let begins = line(&core, "audit", "waits for the object of `returns`,").await?;
    assert_eq!(begins.level, LogLevel::Info);
    assert_eq!(lines(&core, "audit").await?.len(), 1);

    in_time("the retry", core.retry_component("returns")).await?;
    settled(&core).await?;
    let ends = line(&core, "audit", WAITS_NO_MORE).await?;
    assert_eq!(ends.level, LogLevel::Info);
    assert_eq!(lines(&core, "audit").await?.len(), 2);
    only_at(&core, "audit", WAITS, 1).await?;
    only_at(&core, "audit", WAITS_NO_MORE, 1).await?;
    assert_eq!(scripts.script("audit").count(Hook::Start), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
