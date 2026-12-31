// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a failure and an end of the work do to a component, to its object and to the
//! others, through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous model `big-orders` that
//! reads it, and the reactions `email`, which reads the model, and `audit`, which reads
//! the source.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::LifecycleState;
use drasi_lib::status::{Fix, Problem};
use drasi_lib::{DrasiError, DrasiLib};
use drasi_scripted_components::{Gate, Hook, Script, Scripts, With};

use super::new_data_path::{
    builder, disposed_with, hooks, ids, in_time, numbers, push, running, settle, ALL, DEFINITION,
};
use crate::support::{scripted_instance::starts_without, wait_status};

const AUDIT: &str = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

/// Hooks and changes end within this time, for a test in which one does not.
const LIMIT: u64 = 400;

fn with_audit() -> String {
    format!("{DEFINITION}{AUDIT}")
}

async fn all_running(core: &DrasiLib, names: &[&str]) {
    for name in names {
        wait_status(core, name, LifecycleState::Running).await;
    }
}

/// `definition` with [`LIMIT`] as the time limit of each cleanup.
fn with_a_limit(definition: &str) -> String {
    definition.replace(
        "version: 1\n",
        &format!("version: 1\ninstance: {{cleanupTimeoutMs: {LIMIT}}}\n"),
    )
}

/// The instance runs, and nothing waits longer than [`LIMIT`].
async fn running_with_a_limit(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, &with_a_limit(DEFINITION)).build().await?;
    core.start().await?;
    all_running(&core, &ALL).await;
    Ok(core)
}

async fn records(script: &Script, records: usize) -> anyhow::Result<()> {
    let waited = script.wait_records(records).await;
    waited.map_err(anyhow::Error::msg)
}

async fn entered(gate: &Gate) -> anyhow::Result<()> {
    gate.entered().await.map_err(anyhow::Error::msg)
}

/// The mode that each `stop` was told.
fn stopped_with(script: &Script) -> Vec<StopMode> {
    let calls = script.calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Stop(mode) => Some(mode),
            _ => None,
        })
        .collect()
}

/// The problem of this component in the list of what needs fixing.
async fn problem(core: &DrasiLib, name: &str) -> anyhow::Result<Option<Problem>> {
    let causes = core.needs_fixing().await?.into_iter();
    Ok(causes
        .filter(|cause| cause.component == name)
        .map(|cause| cause.problem)
        .next())
}

/// The component is Failed, and what needs fixing says this.
async fn failed(core: &DrasiLib, name: &str, why: &str) -> anyhow::Result<()> {
    wait_status(core, name, LifecycleState::Failed).await;
    let problem = problem(core, name).await?;
    assert!(
        match &problem {
            Some(Problem::Failed { cause }) => cause.contains(why),
            // A lost place (S3, G9): the text names each sender.
            Some(slow @ Problem::TooSlow { .. }) => slow.to_string().contains(why),
            _ => false,
        },
        "{why}: {problem:?}"
    );
    Ok(())
}

/// Every object had one `stop` after its last `start`, and one `dispose` that keeps the
/// data.
fn every_object_ended_once(scripts: &Scripts) {
    for name in ALL {
        let script = scripts.script(name);
        let disposed = script.count(Hook::Dispose);
        assert_eq!(disposed, script.objects().len(), "{name}");
        assert_eq!(hooks(&script).last(), Some(&Hook::Dispose), "{name}");
        assert!(disposed_with(&script).iter().all(|it| *it == Data::Keep));
    }
}

// ---------------------------------------------------------------------
// A failure.
// ---------------------------------------------------------------------

#[tokio::test]
async fn p4_a_failure_of_a_component_changes_no_other() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let [orders, model, email, audit] =
        ["orders", "big-orders", "email", "audit"].map(|name| scripts.script(name));
    model.fail_step(7, Error::permanent("the seventh order"));
    let core = builder(&scripts, &with_audit()).build().await?;
    core.start().await?;
    all_running(&core, &["orders", "big-orders", "email", "audit"]).await;
    for number in 1..=7 {
        push(&orders, number).await?;
    }
    failed(&core, "big-orders", "the seventh order").await?;
    assert_eq!(stopped_with(&model), [StopMode::Abort]);

    push(&orders, 8).await?;
    records(&audit, 8).await?;
    records(&email, 6).await?;
    assert_eq!(ids(&email), numbers(1..=6));
    assert_eq!(core.needs_fixing().await?.len(), 1);
    for name in ["orders", "email", "audit"] {
        wait_status(&core, name, LifecycleState::Running).await;
        let expected = [Hook::Build, Hook::Initialize, Hook::Start];
        assert_eq!(hooks(&scripts.script(name)), expected, "{name}");
    }

    // It goes on at the order that failed (S5).
    core.start_component("big-orders").await?;
    records(&email, 8).await?;
    assert_eq!(ids(&email), numbers(1..=8));
    assert_eq!(model.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `email` finishes what `big-orders` had sent before it failed.
#[tokio::test]
async fn s1_a_reader_finishes_what_a_failed_sender_had_sent() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    scripts
        .script("big-orders")
        .fail_step(4, Error::permanent("the fourth order"));
    let step = email.hold_step();
    let core = running(&scripts).await?;
    for number in 1..=4 {
        push(&scripts.script("orders"), number).await?;
    }
    failed(&core, "big-orders", "the fourth order").await?;
    step.release();
    records(&email, 3).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert_eq!(ids(&email), numbers(1..=3));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p3_an_error_of_run_fails_the_source() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Run, Error::permanent("the shop is closed"));
    let core = builder(&scripts, DEFINITION).build().await?;
    let _ = core.start().await;
    failed(&core, "orders", "the shop is closed").await?;
    assert_eq!(stopped_with(&orders), [StopMode::Abort]);
    all_running(&core, &["big-orders", "email"]).await;
    in_time("the shutdown", core.shutdown()).await.result?;
    every_object_ended_once(&scripts);
    Ok(())
}

/// The graph starts it again by itself, up to the number of retries, and then waits for
/// a request. That request starts the count again.
#[tokio::test]
async fn p8_the_graph_retries_up_to_its_limit() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    // The first start and five retries.
    for step in 1..=6 {
        email.fail_step(step, Error::retryable("the mail server is busy"));
    }
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    in_time("the retries", email.wait_count(Hook::Start, 6))
        .await
        .map_err(anyhow::Error::msg)?;
    failed(&core, "email", "the mail server is busy").await?;
    settle(&core).await?;
    assert_eq!(email.count(Hook::Start), 6);
    assert_eq!(stopped_with(&email), [StopMode::Abort; 6]);

    core.start_component("email").await?;
    records(&email, 1).await?;
    assert_eq!(ids(&email), ["1"]);
    assert_eq!(email.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The `stop` of `email` fails this many times, with a failure that can pass.
fn stop_fails(email: &Script, times: usize) {
    for _ in 0..times {
        email.fail_next(Hook::Stop, Error::retryable("the mail server is busy"));
    }
}

/// `email` stays in Stopping, and what needs fixing says that a retry is the way on.
async fn waits_for_a_retry(core: &DrasiLib) -> anyhow::Result<()> {
    settle(core).await?;
    wait_status(core, "email", LifecycleState::Stopping).await;
    let causes = core.needs_fixing().await?;
    let [cause] = causes.as_slice() else {
        panic!("only the stop of `email` needs a request: {causes:?}");
    };
    assert_eq!(cause.component, "email");
    assert!(
        matches!(&cause.problem, Problem::CleanUpFailed { .. }),
        "{cause:?}"
    );
    assert_eq!(cause.fix, Fix::Retry);
    Ok(())
}

/// Nobody asks again: the graph calls a `stop` that failed again by itself.
#[tokio::test]
async fn p8_the_graph_calls_a_failed_stop_again_by_itself() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    stop_fails(&email, 2);
    let core = running(&scripts).await?;
    let answer = in_time("the stop", core.stop_component("email")).await;
    assert!(answer.is_err(), "the first call failed: {answer:?}");
    settle(&core).await?;
    wait_status(&core, "email", LifecycleState::Stopped).await;
    assert_eq!(stopped_with(&email), [StopMode::Drain; 3]);
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(email.count(Hook::Start), 1);

    in_time("the start", core.start_component("email")).await?;
    push(&scripts.script("orders"), 1).await?;
    records(&email, 1).await?;
    assert_eq!(email.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The `stop` that follows a failure is called again too, and the component is then Failed
/// with that failure.
#[tokio::test]
async fn p8_a_failed_stop_after_a_failure_keeps_that_failure() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_step(1, Error::permanent("no address"));
    stop_fails(&email, 2);
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    failed(&core, "email", "no address").await?;
    settle(&core).await?;
    assert_eq!(stopped_with(&email), [StopMode::Abort; 3]);
    assert_eq!(email.count(Hook::Start), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A `stop` that reaches the time limit has failed as any other and damages nothing: the
/// graph calls it again on the same object, which then runs again.
#[tokio::test]
async fn p8_a_stop_that_reaches_its_time_limit_is_called_again_on_the_same_object(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let gate = email.hold(Hook::Stop);
    let core = running_with_a_limit(&scripts).await?;
    let answer = in_time("the stop", core.stop_component("email")).await;
    assert!(answer.is_err(), "the first call took too long: {answer:?}");
    settle(&core).await?;
    wait_status(&core, "email", LifecycleState::Stopped).await;
    // The gate is closed still: the second call is another one, after the first was cut off.
    gate.release();
    assert_eq!(email.count(Hook::Stop), 2);
    assert_eq!(core.needs_fixing().await?, []);

    in_time("the start", core.start_component("email")).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert_eq!(email.count(Hook::Build), 1);
    assert_eq!(email.count(Hook::Dispose), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p8_a_stop_whose_failure_cannot_pass_waits_for_a_request() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Stop, Error::permanent("the mail server is gone"));
    let core = running(&scripts).await?;
    assert!(core.stop_component("email").await.is_err());
    waits_for_a_retry(&core).await?;
    assert_eq!(email.count(Hook::Stop), 1);

    in_time("the retry", core.retry_component("email")).await?;
    wait_status(&core, "email", LifecycleState::Stopped).await;
    assert_eq!(email.count(Hook::Stop), 2);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The graph calls it again as often as it retries any other failure.
#[tokio::test]
async fn p8_a_stop_that_always_fails_waits_for_a_request_at_the_limit() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    // The call for the request and five retries.
    stop_fails(&email, 6);
    let core = running(&scripts).await?;
    assert!(core.stop_component("email").await.is_err());
    waits_for_a_retry(&core).await?;
    assert_eq!(email.count(Hook::Stop), 6);

    in_time("the retry", core.retry_component("email")).await?;
    wait_status(&core, "email", LifecycleState::Stopped).await;
    assert_eq!(email.count(Hook::Stop), 7);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A reader that was too slow (G9).
// ---------------------------------------------------------------------

/// Pushes more than the buffer of `big-orders` holds for `email`.
async fn push_too_much(scripts: &Scripts) -> anyhow::Result<()> {
    let model = scripts.script("big-orders");
    let port = model.port("out").await.map_err(anyhow::Error::msg)?;
    port.resize(2).await.map_err(anyhow::Error::msg)?;
    for number in 2..=6 {
        push(&scripts.script("orders"), number).await?;
    }
    records(&model, 6).await
}

#[tokio::test]
async fn g9_a_reader_that_lost_its_place_waits_for_a_person() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let step = email.hold_step();
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    entered(&step).await?;
    push_too_much(&scripts).await?;
    failed(
        &core,
        "email",
        "too slow to keep up with its input `big-orders`",
    )
    .await?;
    assert_eq!(stopped_with(&email), [StopMode::Abort]);
    // The graph does not try it again, also not with the next change of the graph.
    core.apply(GraphDefinition::from_yaml(&with_audit())?)
        .await?;
    settle(&core).await?;
    assert_eq!(email.count(Hook::Start), 1);
    failed(
        &core,
        "email",
        "too slow to keep up with its input `big-orders`",
    )
    .await?;
    all_running(&core, &["orders", "big-orders", "audit"]).await;

    step.release();
    core.start_component("email").await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert_eq!(problem(&core, "email").await?, None);
    let before = email.records().len();
    push(&scripts.script("orders"), 7).await?;
    records(&email, before + 1).await?;
    assert_eq!(ids(&email).last().map(String::as_str), Some("7"));
    assert_eq!(email.objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The place was lost while `email` was stopped: the first start says so, and the
/// second one ends the error.
#[tokio::test]
async fn g9_a_place_lost_while_stopped_is_told_at_the_start() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    records(&email, 1).await?;
    in_time("the stop", core.stop_component("email")).await?;
    assert_eq!(stopped_with(&email), [StopMode::Drain]);
    push_too_much(&scripts).await?;

    let _ = core.start_component("email").await;
    failed(
        &core,
        "email",
        "too slow to keep up with its input `big-orders`",
    )
    .await?;
    core.start_component("email").await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    let before = email.records().len();
    push(&scripts.script("orders"), 7).await?;
    records(&email, before + 1).await?;
    assert_eq!(ids(&email).last().map(String::as_str), Some("7"));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A damaged object.
// ---------------------------------------------------------------------

async fn damaged(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    wait_status(core, name, LifecycleState::Failed).await;
    let problem = problem(core, name).await?;
    assert!(
        matches!(&problem, Some(Problem::Damaged { .. })),
        "{problem:?}"
    );
    Ok(())
}

#[tokio::test]
async fn p3_the_next_start_after_damage_builds_a_new_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.panic_next(Hook::Step);
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    damaged(&core, "email").await?;
    assert_eq!(stopped_with(&email), [StopMode::Abort]);

    in_time("the start", core.start_component("email")).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert_eq!(email.objects().len(), 2);
    assert_eq!(disposed_with(&email), [Data::Keep]);
    push(&scripts.script("orders"), 2).await?;
    records(&email, 2).await?;
    // The new object goes on with the data (G6), so the order that failed comes again.
    assert_eq!(ids(&email), ["1", "2"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    every_object_ended_once(&scripts);
    Ok(())
}

/// The start of the instance waits for the new object that a change gives a damaged component:
/// what made the old one fail is not its answer, and a build that fails is.
#[tokio::test]
async fn u6_a_start_of_the_instance_waits_for_the_exchange_of_a_damaged_object(
) -> anyhow::Result<()> {
    for is_built in [true, false] {
        let scripts = Scripts::new();
        let email = scripts.script("email");
        email.panic_next(Hook::Step);
        let core = running(&scripts).await?;
        push(&scripts.script("orders"), 1).await?;
        damaged(&core, "email").await?;
        in_time("the stop", core.stop()).await?;
        let inputs = "inputs: [big-orders]";
        let setting = format!("{inputs}, config: {{ keptSetting: 1 }}");
        let change = GraphDefinition::from_yaml(&DEFINITION.replace(inputs, &setting))?;
        if !is_built {
            email.fail_next(Hook::Initialize, Error::permanent("no room"));
            in_time("the change", async { core.apply(change).await }).await?;
            let answer = in_time("the start", core.start()).await;
            let answer = format!("{:#}", answer.expect_err("no new object"));
            assert!(answer.contains("no room"), "{answer}");
            assert!(!answer.contains("scripted panic"), "{answer}");
            in_time("the shutdown", core.shutdown()).await.result?;
            every_object_ended_once(&scripts);
            continue;
        }
        let build = email.hold(Hook::Initialize);
        in_time("the change", async { core.apply(change).await }).await?;
        entered(&build).await?;
        let mut start = std::pin::pin!(core.start());
        // `orders` runs, so the start is on its way.
        tokio::select! {
            ended = &mut start => anyhow::bail!("the build is at its gate: {ended:?}"),
            _ = wait_status(&core, "orders", LifecycleState::Running) => {}
        }
        in_time("a read", core.status()).await?;
        assert!(futures::poll!(start.as_mut()).is_pending());
        build.release();
        in_time("the start", start).await?;
        all_running(&core, &ALL).await;
        in_time("the shutdown", core.shutdown()).await.result?;
        every_object_ended_once(&scripts);
    }
    Ok(())
}

/// A stop and a start of the whole instance leave it as it is, and the start names it. A start
/// request for it takes a new object (P9).
#[tokio::test]
async fn p3_a_start_of_the_instance_leaves_a_damaged_component_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.panic_next(Hook::Step);
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    damaged(&core, "email").await?;
    in_time("the stop", core.stop()).await?;
    in_time("the start", starts_without(&core, &["email"])).await;
    settle(&core).await?;
    damaged(&core, "email").await?;
    all_running(&core, &["orders", "big-orders"]).await;
    assert_eq!((email.objects().len(), email.count(Hook::Start)), (1, 1));

    in_time("the start of email", core.start_component("email")).await?;
    all_running(&core, &ALL).await;
    assert_eq!(email.objects().len(), 2);
    assert_eq!(scripts.script("big-orders").objects().len(), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    every_object_ended_once(&scripts);
    Ok(())
}

// ---------------------------------------------------------------------
// A stop.
// ---------------------------------------------------------------------

/// Stopping is published when the stop is asked for, for every member, and the hook
/// comes when the drain is over.
#[tokio::test]
async fn g4_a_component_is_stopping_from_the_request_on() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let step = email.hold_step();
    let core = running(&scripts).await?;
    for number in 1..=3 {
        push(&scripts.script("orders"), number).await?;
    }
    entered(&step).await?;
    let stop = in_time("the stop", core.stop());
    let look = async {
        for name in ALL {
            wait_status(&core, name, LifecycleState::Stopping).await;
        }
        // Nothing changes while `email` drains.
        tokio::time::sleep(Duration::from_millis(50)).await;
        for name in ALL {
            wait_status(&core, name, LifecycleState::Stopping).await;
        }
        assert_eq!(email.count(Hook::Stop), 0);
        step.release();
    };
    let (stopped, ()) = tokio::join!(stop, look);
    stopped?;
    assert_eq!(ids(&email), numbers(1..=3));
    for name in ALL {
        assert_eq!(stopped_with(&scripts.script(name)), [StopMode::Drain]);
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A failure during the drain of a stop is the answer of the stop, and it stays.
#[tokio::test]
async fn p13_a_failure_during_the_drain_of_a_stop_is_told() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let step = email.hold_step();
    email.fail_step(2, Error::retryable("the mailbox is full"));
    let core = running(&scripts).await?;
    for number in 1..=3 {
        push(&scripts.script("orders"), number).await?;
    }
    entered(&step).await?;
    let stop = in_time("the stop", core.stop());
    let release = async {
        wait_status(&core, "email", LifecycleState::Stopping).await;
        step.release();
    };
    let (stopped, ()) = tokio::join!(stop, release);
    let error = format!("{:#}", stopped.expect_err("an order was not handled"));
    assert!(error.contains("the mailbox is full"), "{error}");
    failed(&core, "email", "the mailbox is full").await?;
    assert_eq!(stopped_with(&email), [StopMode::Abort]);
    for name in ["orders", "big-orders"] {
        wait_status(&core, name, LifecycleState::Stopped).await;
        assert_eq!(stopped_with(&scripts.script(name)), [StopMode::Drain]);
    }

    in_time("the start", core.start()).await?;
    records(&email, 3).await?;
    assert_eq!(ids(&email), numbers(1..=3));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn p13_a_failure_during_the_stop_of_one_component_is_told() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let step = email.hold_step();
    email.fail_step(2, Error::permanent("the mailbox is full"));
    let core = running(&scripts).await?;
    for number in 1..=2 {
        push(&scripts.script("orders"), number).await?;
    }
    entered(&step).await?;
    let stop = in_time("the stop", core.stop_component("email"));
    let release = async {
        wait_status(&core, "email", LifecycleState::Stopping).await;
        step.release();
    };
    let (stopped, ()) = tokio::join!(stop, release);
    let error = format!("{:#}", stopped.expect_err("an order was not handled"));
    assert!(error.contains("the mailbox is full"), "{error}");
    failed(&core, "email", "the mailbox is full").await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A stop waits for its limit and then forces: its answer names the component, and
/// nothing goes back to Running. A second stop has nothing left to do.
#[tokio::test]
async fn g4_a_stop_that_reaches_its_limit_names_the_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let step = email.hold_step();
    let core = running_with_a_limit(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    entered(&step).await?;
    let error = in_time("the stop", core.stop()).await;
    let error = format!("{:#}", error.expect_err("the order was not handled"));
    let id = core.component("email").await?.id.to_string();
    assert!(error.contains(&id), "{id}: {error}");
    for name in ALL {
        wait_status(&core, name, LifecycleState::Stopped).await;
        assert_eq!(scripts.script(name).count(Hook::Stop), 1, "{name}");
    }
    assert_eq!(stopped_with(&email), [StopMode::Abort]);
    in_time("the next stop", core.stop()).await?;
    assert_eq!(email.count(Hook::Stop), 1);

    // The order was not handled, so it comes again.
    step.release();
    in_time("the start", core.start()).await?;
    records(&email, 1).await?;
    assert_eq!(ids(&email), ["1"]);
    in_time("the shutdown", core.shutdown()).await.result?;
    every_object_ended_once(&scripts);
    Ok(())
}

#[tokio::test]
async fn p14_a_second_stop_and_a_second_shutdown_beside_the_first_call_nothing_twice(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    let stops = async { tokio::join!(core.stop(), core.stop()) };
    let (first, _) = in_time("two stops", stops).await;
    first?;
    let ends = async { tokio::join!(core.shutdown(), core.shutdown()) };
    let (first, second) = in_time("two shutdowns", ends).await;
    first.result?;
    second.result?;
    assert_eq!(ids(&scripts.script("email")), ["1"]);
    for name in ALL {
        assert_eq!(scripts.script(name).count(Hook::Stop), 1, "{name}");
    }
    every_object_ended_once(&scripts);
    Ok(())
}

#[tokio::test]
async fn p2_a_stop_hook_that_fails_is_called_again_at_the_next_stop() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    // The graph calls the hook again by itself only for a failure that can pass (P8).
    email.fail_next(Hook::Stop, Error::permanent("a mail is on its way"));
    let core = running(&scripts).await?;
    let error = in_time("the stop", core.stop()).await;
    let error = format!("{:#}", error.expect_err("the hook failed"));
    assert!(error.contains("a mail is on its way"), "{error}");
    wait_status(&core, "email", LifecycleState::Stopping).await;
    let problem = problem(&core, "email").await?;
    assert!(
        matches!(&problem, Some(Problem::CleanUpFailed { cause }) if cause.contains("a mail")),
        "{problem:?}"
    );
    in_time("the next stop", core.stop()).await?;
    wait_status(&core, "email", LifecycleState::Stopped).await;
    assert_eq!(email.count(Hook::Stop), 2);
    in_time("the shutdown", core.shutdown()).await.result?;
    every_object_ended_once(&scripts);
    Ok(())
}

#[tokio::test]
async fn p14_a_hook_that_does_not_end_does_not_hold_the_shutdown() -> anyhow::Result<()> {
    for hook in [Hook::Stop, Hook::Dispose] {
        let scripts = Scripts::new();
        let email = scripts.script("email");
        let gate = email.hold(hook);
        let core = running_with_a_limit(&scripts).await?;
        let id = core.component("email").await?.id.to_string();
        let answer = in_time("the shutdown", core.shutdown()).await.result;
        let error = format!("{:#}", answer.expect_err("the hook did not end"));
        assert!(error.contains(&id), "{hook:?}: {error}");
        gate.release();
        // The others are gone, and `email` gets its end at the next request.
        for name in ["orders", "big-orders"] {
            assert_eq!(scripts.script(name).count(Hook::Dispose), 1, "{name}");
        }
        let _ = in_time("the next shutdown", core.shutdown()).await;
        assert_eq!(hooks(&email).last(), Some(&Hook::Dispose), "{hook:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------------
// A shutdown.
// ---------------------------------------------------------------------

/// What was pushed is delivered, in the order of the data.
#[tokio::test]
async fn p14_a_shutdown_drains_in_the_order_of_the_data() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (model, email) = (scripts.script("big-orders"), scripts.script("email"));
    let steps = [model.hold_step(), email.hold_step()];
    let core = running(&scripts).await?;
    for number in 1..=20 {
        push(&scripts.script("orders"), number).await?;
    }
    entered(&steps[0]).await?;
    let shutdown = in_time("the shutdown", core.shutdown());
    let release = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        for step in &steps {
            step.release();
        }
    };
    let (ended, ()) = tokio::join!(shutdown, release);
    ended.result?;
    assert_eq!(ids(&email), numbers(1..=20));
    let calls = scripts.calls();
    let stops: Vec<_> = calls
        .iter()
        .filter(|call| call.hook == Hook::Stop)
        .map(|call| (call.component.as_str(), call.with.clone()))
        .collect();
    assert_eq!(
        stops,
        ALL.map(|name| (name, With::Stop(StopMode::Drain))),
        "{calls:?}"
    );
    every_object_ended_once(&scripts);
    Ok(())
}

/// The work of a stopped component is at its end, so the panic comes when the graph
/// drops the step that does not end.
struct Fragile;

#[derive(Settings)]
struct FragileSettings {}

impl Component for Fragile {
    type Settings = FragileSettings;
    const KIND: &'static str = "test.reaction/fragile";
    fn ports(_: &FragileSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }
    fn build(_: FragileSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::Reaction(Box::new(self))
    }
}

struct PanicsWhenDropped;

impl Drop for PanicsWhenDropped {
    fn drop(&mut self) {
        panic!("dropped in the middle");
    }
}

impl Reaction for Fragile {
    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        let _held = PanicsWhenDropped;
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// The object comes back damaged to an operation that did not ask it to work, and the
/// graph says so.
#[tokio::test]
async fn p3_damage_that_comes_with_a_forced_stop_is_told() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let definition = DEFINITION.replace("test.reaction/scripted", Fragile::KIND);
    let core = builder(&scripts, &with_a_limit(&definition))
        .with_component::<Fragile>()
        .build()
        .await?;
    core.start().await?;
    all_running(&core, &ALL).await;
    push(&scripts.script("orders"), 1).await?;
    records(&scripts.script("big-orders"), 1).await?;
    let stopped = in_time("the stop", core.stop()).await;
    let error = format!("{:#}", stopped.expect_err("the order was not handled"));
    assert!(error.contains("dropped in the middle"), "{error}");
    damaged(&core, "email").await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The log.
// ---------------------------------------------------------------------

/// A source and a reaction that write to the log where they work.
struct Talks;

impl Component for Talks {
    type Settings = FragileSettings;
    const KIND: &'static str = "test.source/talks";
    fn ports(_: &FragileSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out").schema(Schema::node("Order"));
        Ok(())
    }
    fn build(_: FragileSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }
    async fn start(&mut self) -> Result<()> {
        log::info!("the shop is built");
        Ok(())
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::Source(Box::new(self))
    }
}

impl Source for Talks {
    async fn run(&self, out: &Outputs) -> Result<()> {
        log::info!("the shop opens");
        let order = Change::insert(Node::new("Order", "1"));
        out.push("out", order).await?;
        std::future::pending().await
    }
}

struct Writes;

impl Component for Writes {
    type Settings = FragileSettings;
    const KIND: &'static str = "test.reaction/writes";
    fn ports(_: &FragileSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }
    fn build(_: FragileSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }
    async fn start(&mut self) -> Result<()> {
        log::info!("the post office is built");
        Ok(())
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::Reaction(Box::new(self))
    }
}

impl Reaction for Writes {
    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        log::info!("a mail goes out");
        Ok(())
    }
}

/// A model that writes to the log in each step. The first step of each object fails, and
/// the graph tries it again.
struct Counts(AtomicBool);

impl Component for Counts {
    type Settings = FragileSettings;
    const KIND: &'static str = "test.continuous-model/counts";
    fn ports(_: &FragileSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }
    fn build(_: FragileSettings, _: &Build) -> Result<Self> {
        Ok(Self(AtomicBool::new(false)))
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::ContinuousModel(Box::new(self))
    }
}

impl ContinuousModel for Counts {
    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if !self.0.swap(true, Ordering::AcqRel) {
            log::info!("the counter is stuck");
            return Err(Error::retryable("the counter is stuck"));
        }
        log::info!("an order is counted");
        Ok(step.push("out", record.changes().to_vec())?)
    }
}

/// The lines that are in the log of a component now.
async fn log_now(core: &DrasiLib, name: &str) -> anyhow::Result<Vec<String>> {
    use futures::{FutureExt as _, StreamExt as _};
    let selector = drasi_lib::status::LogSelector::Component(name.to_owned());
    let mut log = Box::pin(core.logs(selector).await?);
    let mut lines = Vec::new();
    while let Some(Some(line)) = log.next().now_or_never() {
        lines.push(line.message);
    }
    Ok(lines)
}

/// The graph starts `big-orders` again by itself, and `small-orders` beside it. Each line
/// of a step is in the log of the component that wrote it, and in no other.
#[tokio::test]
async fn the_log_of_a_component_has_the_lines_of_no_other() -> anyhow::Result<()> {
    let definition = "
version: 1
sources:
  orders: { kind: test.source/talks }
continuousModels:
  big-orders: { kind: test.continuous-model/counts, bootstrap: none, inputs: [orders] }
  small-orders: { kind: test.continuous-model/counts, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/writes, bootstrap: none, inputs: [big-orders] }
  audit: { kind: test.reaction/writes, bootstrap: none, inputs: [small-orders] }
";
    let core = DrasiLib::builder()
        .with_component::<Talks>()
        .with_component::<Counts>()
        .with_component::<Writes>()
        .with_definition_yaml(definition)
        .build()
        .await?;
    // The first step can fail before all have started, and the answer says so then.
    match core.start().await {
        Ok(()) | Err(DrasiError::PartialStart { .. }) => {}
        Err(error) => return Err(error.into()),
    }
    // The last line of all: each reaction has the order.
    for name in ["email", "audit"] {
        log_has(&core, name, "a mail goes out").await?;
    }
    let of = |wanted: &[&str], lines: Vec<String>| -> Vec<String> {
        let ours = lines.into_iter();
        ours.filter(|line| wanted.iter().any(|it| line.contains(it)))
            .collect()
    };
    let all = [
        "the shop opens",
        "the counter is stuck",
        "an order is counted",
        "a mail goes out",
    ];
    for (name, expected) in [
        ("orders", &all[..1]),
        ("big-orders", &all[1..3]),
        ("small-orders", &all[1..3]),
        ("email", &all[3..]),
        ("audit", &all[3..]),
    ] {
        let mut its = log_now(&core, name).await?;
        // The lines that the graph writes about this component are not its own.
        its.retain(|line| !line.starts_with(&format!("`{name}` ")));
        assert_eq!(of(&all, its), expected, "{name}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The start of the instance names a component that has failed, also while its `stop` goes on:
/// a component that fails is in Stopping before it is Failed.
#[tokio::test]
async fn a_partial_start_names_a_component_that_still_stops() -> anyhow::Result<()> {
    let definition = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  returns: { kind: test.source/scripted }
";
    let scripts = Scripts::new();
    let (orders, returns) = (scripts.script("orders"), scripts.script("returns"));
    orders.fail_next(Hook::Run, Error::permanent("the upstream is gone"));
    // A `stop` that takes longer than the limit is called again by the graph (P8), so each
    // call waits.
    let stops: Vec<_> = (0..6).map(|_| orders.hold(Hook::Stop)).collect();
    // The start of the instance goes on until `orders` is in Stopping.
    let start = returns.hold(Hook::Start);
    let core = builder(&scripts, &with_a_limit(definition)).build().await?;
    let (started, looked) = tokio::join!(in_time("the start", core.start()), async {
        in_time("the stop", entered(&stops[0])).await?;
        start.release();
        anyhow::Ok(())
    });
    looked?;
    let state = core.component("orders").await?.state;
    stops.iter().for_each(|stop| stop.release());
    assert_eq!(state, LifecycleState::Stopping);
    match started {
        Err(DrasiError::PartialStart { failed, .. }) => assert_eq!(failed, ["orders"]),
        other => anyhow::bail!("expected a partial start, got {other:?}"),
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Waits until the log of a component has this line.
async fn log_has(core: &DrasiLib, name: &str, line: &str) -> anyhow::Result<()> {
    use futures::StreamExt as _;
    let selector = drasi_lib::status::LogSelector::Component(name.to_owned());
    let mut log = Box::pin(core.logs(selector).await?);
    in_time(name, async {
        while let Some(found) = log.next().await {
            if found.message.contains(line) {
                return;
            }
        }
        panic!("the log of {name} ended");
    })
    .await;
    Ok(())
}

/// A line of each component is in its own log.
async fn logs_have(lines: [(&str, &str); 2]) -> anyhow::Result<()> {
    let definition = "
version: 1
sources:
  orders: { kind: test.source/talks }
reactions:
  email: { kind: test.reaction/writes, bootstrap: none, inputs: [orders] }
";
    let core = DrasiLib::builder()
        .with_component::<Talks>()
        .with_component::<Writes>()
        .with_definition_yaml(definition)
        .build()
        .await?;
    core.start().await?;
    for (name, line) in lines {
        log_has(&core, name, line).await?;
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn the_log_of_a_component_has_the_lines_of_its_hooks() -> anyhow::Result<()> {
    logs_have([("orders", "the shop is built"), ("email", "the post office is built")]).await
}

#[tokio::test]
async fn the_log_of_a_component_has_the_lines_of_its_work() -> anyhow::Result<()> {
    logs_have([("orders", "the shop opens"), ("email", "a mail goes out")]).await
}

// ---------------------------------------------------------------------
// A pause for a change, and a change that is given up.
// ---------------------------------------------------------------------

/// `big-orders` gets another reader while it has orders to process: it is not paused.
#[tokio::test]
async fn k2_a_sender_that_is_busy_gets_another_reader() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, model) = (scripts.script("orders"), scripts.script("big-orders"));
    let core = running(&scripts).await?;
    let step = model.hold_step();
    for number in 1..=5 {
        push(&orders, number).await?;
    }
    entered(&step).await?;
    let reads_the_model = AUDIT.replace("[orders]", "[big-orders]");
    let changed = GraphDefinition::from_yaml(&format!("{DEFINITION}{reads_the_model}"))?;
    let change = async {
        core.apply(changed).await?;
        settle(&core).await
    };
    let release = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        step.release();
    };
    let (changed, ()) = in_time("the change", async { tokio::join!(change, release) }).await;
    changed?;
    all_running(&core, &["orders", "big-orders", "email", "audit"]).await;
    push(&orders, 6).await?;
    let email = scripts.script("email");
    records(&email, 6).await?;
    assert_eq!(ids(&email), numbers(1..=6));
    let expected = [Hook::Build, Hook::Initialize, Hook::Start];
    assert_eq!(hooks(&model), expected);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A change waits for a step of `email` that does not end. At the limit the step is cut
/// and the change goes on: the new object has the new setting, and gets the same order.
#[tokio::test]
async fn g4_g6_a_drain_that_reaches_its_limit_does_not_stop_the_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let step = email.hold_step();
    let core = running_with_a_limit(&scripts).await?;
    push(&scripts.script("orders"), 1).await?;
    entered(&step).await?;
    let changed = core
        .update_component("email", |entry| entry.setting("keptSetting", 2))
        .await?;
    in_time("the change", core.settled(changed.revision)).await?;
    all_running(&core, &ALL).await;
    push(&scripts.script("orders"), 2).await?;
    in_time("the orders", async {
        while !ids(&email).iter().any(|id| id == "2") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    // The first call of the step was cut, and did nothing.
    assert_eq!(ids(&email), ["1", "2"]);
    assert_eq!(email.objects().len(), 2);
    let with = email
        .calls()
        .into_iter()
        .filter_map(|call| match call.with {
            With::Build { settings, .. } => Some(settings.kept_setting),
            _ => None,
        });
    assert_eq!(with.last(), Some(Some(2.into())));
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    every_object_ended_once(&scripts);
    Ok(())
}
