// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What Settled says to a host that pushes (P12, B1, G1): the data flow has
//! followed the states, so one order that is pushed after it reaches `email`.

use std::{future::IntoFuture as _, time::Duration};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::Request,
    status::{ChangeEnd, ChangeStatus, Fix, LogSelector, Problem},
    DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Scripts, With};
use futures::FutureExt as _;

use super::real_query::{builder, definition, in_time, lines, order, push, settled, BIG_ORDERS};
use super::stores::{on_disk, stored, STORE};
use crate::support::{flowing::SMALL_BUFFER, scripted_instance as scripted};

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

/// The live setting of `big-orders` and of `email`, and `more` settings of the instance.
fn with_settings(big_orders: u32, email: u32, more: &str) -> String {
    let mut graph = scripted::DEFINITION.replacen("orders: { kind", SMALL_BUFFER, 1);
    for value in [big_orders, email] {
        let live = format!("bootstrap : none, config: {{ liveSetting: {value} }}");
        graph = graph.replacen("bootstrap: none", &live, 1);
    }
    format!("{graph}instance: {{ constructionTimeoutMs: 500{more} }}\n")
}

/// A change gives `big-orders` and `email` a live setting, and it ends at its time limit while
/// `big-orders` works on its first order. `more` are other settings of the instance.
async fn a_step_outlasts_the_change(
    scripts: &Scripts,
    more: &str,
) -> anyhow::Result<(DrasiLib, Gate)> {
    let core = scripted::started(scripts, &with_settings(0, 0, more)).await?;
    let step = scripts.script("big-orders").hold_step();
    scripted::push(&scripts.script("orders"), 1).await?;
    scripted::entered(&step).await?;
    let after = scripted::yaml(&with_settings(1, 1, more))?;
    let revision = core.apply(after).await?.revision;
    let ends = async {
        while core.status().await?.applied_revision != Some(revision) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        anyhow::Ok(())
    };
    in_time("the change", ends).await?;
    Ok((core, step))
}

/// UF4: the object takes its setting after the step, and once. No pass comes while it is still
/// to answer, and a change of `email` does not give it again. `email` has its own by then.
#[tokio::test(start_paused = true)]
async fn p12_uf4_the_graph_is_changing_until_an_object_has_its_setting() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, step) = a_step_outlasts_the_change(&scripts, "").await?;
    let given =
        || ["big-orders", "email"].map(|it| scripts.script(it).count(Hook::SettingsChanged));
    let mut told = std::pin::pin!(core.watch());
    // These are of the change itself.
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(1), told.next()).await {}
    let pass = tokio::time::timeout(Duration::from_secs(20), told.next()).await;
    assert!(pass.is_err(), "a pass came: {pass:?}");
    assert_eq!(given(), [0, 1]);
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    let next = scripted::yaml(&with_settings(1, 2, ""))?;
    in_time("the change", core.apply(next).into_future()).await?;
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(given(), [0, 2]);
    step.release();
    settled(&core).await?;
    assert_eq!(given(), [1, 2]);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `needsNew`: `big-orders` fails before it can take the setting, so a new object gets it. That
/// one keeps the data, and the error with it (UF5).
#[tokio::test(start_paused = true)]
async fn p12_uf4_a_component_that_fails_before_it_has_its_setting_gets_a_new_object(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, step) = a_step_outlasts_the_change(&scripts, "").await?;
    for number in 2..=5 {
        scripted::push(&scripts.script("orders"), number).await?;
    }
    step.release();
    settled(&core).await?;
    let model = scripts.script("big-orders");
    let two = [scripted::STARTED, [Hook::Stop, Hook::Build, Hook::Initialize]].concat();
    assert_eq!(scripted::hooks(&model)[..two.len()], two);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(
        (state, model.count(Hook::Start)),
        (LifecycleState::Failed, 2)
    );
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `updateDue`: a stop reaches its limit and cuts the step. `big-orders` gets the setting at
/// rest, and stays Stopped. The graph is not idle before that.
#[tokio::test(start_paused = true)]
async fn p12_uf4_a_component_that_is_stopped_before_it_has_its_setting_gets_it_at_rest(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, _step) = a_step_outlasts_the_change(&scripts, ", cleanupTimeoutMs: 500").await?;
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it was cut");
    in_time("the work", core.idle()).await?;
    let model = scripts.script("big-orders");
    let expected = [&scripted::STARTED[..], &[Hook::Stop, Hook::SettingsChanged]].concat();
    assert_eq!(scripted::hooks(&model), expected);
    settled(&core).await?;
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Stopped);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The same, and a person starts it again before the graph has given it the setting. The clock
/// stands still while something can go on, so nothing comes between the two calls.
#[tokio::test(start_paused = true)]
async fn p12_uf4_a_component_that_is_started_again_first_gets_its_setting_while_it_works(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, _step) = a_step_outlasts_the_change(&scripts, ", cleanupTimeoutMs: 500").await?;
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it was cut");
    in_time("the start", core.start_component("big-orders")).await?;
    settled(&core).await?;
    let model = scripts.script("big-orders");
    let again = [Hook::Stop, Hook::Start, Hook::SettingsChanged];
    let expected = [&scripted::STARTED[..], &again].concat();
    assert_eq!(scripted::hooks(&model), expected);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Running);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The same with a retry of a component that failed.
#[tokio::test(start_paused = true)]
async fn p12_uf4_a_component_that_is_retried_first_gets_its_setting_while_it_works(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, step) = a_step_outlasts_the_change(&scripts, "").await?;
    for number in 2..=5 {
        scripted::push(&scripts.script("orders"), number).await?;
    }
    step.release();
    crate::support::wait_status(&core, "big-orders", LifecycleState::Failed).await;
    in_time("the retry", core.retry_component("big-orders")).await?;
    settled(&core).await?;
    let model = scripts.script("big-orders");
    let again = [Hook::Stop, Hook::Start, Hook::SettingsChanged];
    let expected = [&scripted::STARTED[..], &again].concat();
    assert_eq!(scripted::hooks(&model), expected);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Running);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `updateDue` holds in Stopping too. Only a person ends a `stop` that failed for good, and the
/// graph does not wait for that.
#[tokio::test(start_paused = true)]
async fn p12_uf4_a_component_whose_stop_failed_for_good_gets_its_setting() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, _step) = a_step_outlasts_the_change(&scripts, ", cleanupTimeoutMs: 500").await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Stop, Error::permanent("it is in use"));
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it failed");
    settled(&core).await?;
    let expected = [&scripted::STARTED[..], &[Hook::Stop, Hook::SettingsChanged]].concat();
    assert_eq!(scripted::hooks(&model), expected);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Stopping);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [cause] if matches!(cause.problem, Problem::CleanUpFailed { .. })),
        "{causes:?}"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// UF4: the runner has answered for the work that was cut, and nobody has heard it. The next
/// setting has its own answer.
#[tokio::test(start_paused = true)]
async fn uf4_a_component_whose_stop_was_cut_takes_the_next_setting() -> anyhow::Result<()> {
    let more = ", cleanupTimeoutMs: 500";
    let scripts = Scripts::new();
    let (core, _step) = a_step_outlasts_the_change(&scripts, more).await?;
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it was cut");
    settled(&core).await?;
    in_time("the start", core.start_component("big-orders")).await?;
    let next = scripted::yaml(&with_settings(2, 1, more))?;
    in_time("the change", core.apply(next).into_future()).await?;
    settled(&core).await?;
    let calls = scripts.script("big-orders").calls().into_iter();
    let given: Vec<_> = calls
        .filter_map(|call| match call.with {
            With::Settings(settings) => settings.live_setting,
            _ => None,
        })
        .collect();
    assert_eq!(given, [1, 2]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// U4, P8: `big-orders` has refused `liveSetting: 2`, and its `stop` failed for good before or
/// after that: these are its hooks. The refusal ends the update, so nothing is called again until
/// a person asks. The retry of the `stop` leaves it Failed with the refusal, its object is not
/// used again, and the next setting comes with a new one.
async fn rests_with_the_refusal(
    core: &DrasiLib,
    scripts: &Scripts,
    hooks: [Hook; 2],
    next: LifecycleState,
) -> anyhow::Result<()> {
    let model = scripts.script("big-orders");
    let called = || scripted::hooks(&model).split_off(scripted::STARTED.len());
    settled(core).await?;
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(called(), hooks);
    let state = scripted::state(core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Stopping);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [it] if matches!(it.problem, Problem::CleanUpFailed { .. }) && it.fix == Fix::Retry),
        "{causes:?}"
    );

    in_time("the retry", core.retry_component("big-orders")).await?;
    settled(core).await?;
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(called(), [&hooks[..], &[Hook::Stop]].concat());
    let state = scripted::state(core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Failed);
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [it] if matches!(it.problem, Problem::UpdateRefused { .. })),
        "{causes:?}"
    );

    let after = scripted::yaml(&with_settings(3, 0, ""))?;
    in_time("the change", core.apply(after).into_future()).await?;
    settled(core).await?;
    assert_eq!(built_with(scripts), [0, 3]);
    assert_eq!(scripted::state(core, "big-orders").await?, next);
    assert_eq!(core.needs_fixing().await?, []);
    Ok(())
}

/// The live setting with which each object of `big-orders` was built.
fn built_with(scripts: &Scripts) -> Vec<u64> {
    let calls = scripts.script("big-orders").calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => settings.live_setting,
        _ => None,
    });
    built.filter_map(|value| value.as_u64()).collect()
}

#[tokio::test(start_paused = true)]
async fn u4_p8_a_stop_that_fails_after_a_refusal_gives_no_setting_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = scripted::started(&scripts, &with_settings(0, 0, "")).await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::SettingsChanged, Error::permanent("not this"));
    model.fail_next(Hook::Stop, Error::permanent("it is in use"));
    let change = scripted::yaml(&with_settings(2, 0, ""))?;
    in_time("the change", core.apply(change).into_future()).await?;
    let hooks = [Hook::SettingsChanged, Hook::Stop];
    rests_with_the_refusal(&core, &scripts, hooks, LifecycleState::Running).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A person had stopped it, so its new object is not started.
#[tokio::test(start_paused = true)]
async fn u4_p8_a_refusal_after_a_stop_that_failed_calls_no_stop_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = scripted::started(&scripts, &with_settings(0, 0, "")).await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Stop, Error::permanent("it is in use"));
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it failed");
    model.fail_next(Hook::SettingsChanged, Error::permanent("not this"));
    let change = scripted::yaml(&with_settings(2, 0, ""))?;
    in_time("the change", core.apply(change).into_future()).await?;
    let hooks = [Hook::Stop, Hook::SettingsChanged];
    rests_with_the_refusal(&core, &scripts, hooks, LifecycleState::Stopped).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Rule 17, `needsNew`: the object refuses `liveSetting: 1` when 2 is accepted, while the change
/// of 2 waits for it or after that. It is no answer to 2, so a new object gets that.
#[tokio::test(start_paused = true)]
async fn u4_a_refusal_of_an_earlier_setting_is_no_answer_to_the_next() -> anyhow::Result<()> {
    for has_ended in [false, true] {
        let scripts = Scripts::new();
        let (core, step) = a_step_outlasts_the_change(&scripts, "").await?;
        let model = scripts.script("big-orders");
        model.fail_next(Hook::SettingsChanged, Error::permanent("not this"));
        let next = scripted::yaml(&with_settings(2, 1, ""))?;
        in_time("the change", core.apply(next).into_future()).await?;
        if has_ended {
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
        step.release();
        settled(&core).await?;
        assert_eq!(built_with(&scripts), [0, 2], "{has_ended}");
        let state = scripted::state(&core, "big-orders").await?;
        assert_eq!(state, LifecycleState::Running, "{has_ended}");
        assert_eq!(core.needs_fixing().await?, []);
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// The same, and the `stop` after the refusal fails for good. The object that refused gets no
/// other setting: the new one waits until a person's retry has ended that `stop` (P8).
#[tokio::test(start_paused = true)]
async fn u4_p8_the_object_for_the_next_setting_waits_for_the_stop_of_the_one_that_refused(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, step) = a_step_outlasts_the_change(&scripts, "").await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::SettingsChanged, Error::permanent("not this"));
    model.fail_next(Hook::Stop, Error::permanent("it is in use"));
    let next = scripted::yaml(&with_settings(2, 1, ""))?;
    in_time("the change", core.apply(next).into_future()).await?;
    step.release();
    settled(&core).await?;
    tokio::time::sleep(Duration::from_secs(20)).await;
    let refused = [Hook::SettingsChanged, Hook::Stop];
    let expected = [&scripted::STARTED[..], &refused, &scripted::STARTED[..2]].concat();
    assert_eq!(scripted::hooks(&model), expected);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Stopping);

    in_time("the retry", core.retry_component("big-orders")).await?;
    settled(&core).await?;
    assert_eq!(built_with(&scripts), [0, 2]);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Running);
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// How often the log of `big-orders` says that it has failed.
async fn told(core: &DrasiLib) -> anyhow::Result<usize> {
    // A thread keeps the lines. After this it has each one that was written before.
    drasi_lib::init_default_subscriber()?.flush().await?;
    let its = LogSelector::Component("big-orders".to_owned());
    let mut log = Box::pin(core.logs(its).await?);
    let mut told = 0;
    while let Some(Some(line)) = log.next().now_or_never() {
        told += usize::from(line.message.contains("has failed"));
    }
    Ok(told)
}

/// `requestStop` in `spec/drasilib_unit.qnt`: a stop of a person takes back no refusal, while the
/// `stop` of the graph goes on or after that has failed for good.
#[tokio::test(start_paused = true)]
async fn u4_a_stop_takes_back_no_refusal() -> anyhow::Result<()> {
    for has_failed in [false, true] {
        let scripts = Scripts::new();
        let core = scripted::started(&scripts, &with_settings(0, 0, "")).await?;
        let model = scripts.script("big-orders");
        model.fail_next(Hook::SettingsChanged, Error::permanent("not this"));
        let goes_on = (!has_failed).then(|| model.hold(Hook::Stop));
        if has_failed {
            model.fail_next(Hook::Stop, Error::permanent("it is in use"));
        }
        let change = scripted::yaml(&with_settings(2, 0, ""))?;
        in_time("the change", core.apply(change).into_future()).await?;
        match &goes_on {
            Some(stop) => scripted::entered(stop).await?,
            None => settled(&core).await?,
        }
        let stops = async {
            // The clock moves when no task can go on, so the stop has been asked for.
            tokio::time::sleep(Duration::from_millis(1)).await;
            goes_on.iter().for_each(Gate::release);
        };
        // It says that the `stop` has ended.
        let (stopped, ()) = tokio::join!(core.stop_component("big-orders"), stops);
        stopped?;
        settled(&core).await?;
        let state = scripted::state(&core, "big-orders").await?;
        assert_eq!(state, LifecycleState::Failed, "{has_failed}");
        let causes = core.needs_fixing().await?;
        assert!(
            matches!(&causes[..], [it] if matches!(it.problem, Problem::UpdateRefused { .. })),
            "{has_failed}: {causes:?}"
        );
        assert!(core.start_component("big-orders").await.is_err());
        assert_eq!(model.count(Hook::Start), 1, "{has_failed}");
        // The refusal has one line. A `stop` that failed has one too, and is followed by it.
        let lines = if has_failed { 3 } else { 1 };
        assert_eq!(told(&core).await?, lines, "{has_failed}");
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// `apply` in `spec/unit_change.qnt`: a component that is removed has no update. So the graph
/// rests when its `stop` or its `dispose` has failed for good, and a retry lets it leave (P8).
#[tokio::test(start_paused = true)]
async fn p12_p8_a_removal_ends_the_update_of_its_component() -> anyhow::Result<()> {
    for hook in [Hook::Stop, Hook::Dispose] {
        let scripts = Scripts::new();
        let (core, _step) = a_step_outlasts_the_change(&scripts, ", cleanupTimeoutMs: 500").await?;
        let model = scripts.script("big-orders");
        model.fail_next(hook, Error::permanent("it is in use"));
        let removed = core.remove_component("big-orders");
        in_time("the removal", removed.into_future()).await?;
        settled(&core).await?;
        in_time("the work", core.idle()).await?;
        assert_eq!(core.status().await?.change, ChangeStatus::Settled);
        assert_eq!(model.count(Hook::SettingsChanged), 0);
        let causes = core.needs_fixing().await?;
        let mut causes = causes.iter().filter(|it| it.component == "big-orders");
        let clean_up = causes.find(|it| matches!(it.problem, Problem::CleanUpFailed { .. }));
        assert_eq!(clean_up.map(|it| it.fix), Some(Fix::Retry), "{hook:?}");
        in_time("the retry", core.retry_component("big-orders")).await?;
        settled(&core).await?;
        assert!(
            core.component("big-orders").await.is_err(),
            "{hook:?}: it has left"
        );
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// A put-back leaves the update that there was before the change, also when that removes the
/// component. A stop cuts its work while the change is prepared, so only that update can bring
/// the setting. The change fails when `Initialize` of `email` reaches its limit.
#[tokio::test(start_paused = true)]
async fn uf3_a_removal_that_is_put_back_leaves_the_update_of_its_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, _step) = a_step_outlasts_the_change(&scripts, ", cleanupTimeoutMs: 100").await?;
    let [model, email] = ["big-orders", "email"].map(|it| scripts.script(it));
    let prepares = email.hold(Hook::Initialize);
    let without = "
version: 1
sources: { orders: { kind: test.source/scripted } }
reactions: { email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] } }
instance: { constructionTimeoutMs: 500, cleanupTimeoutMs: 100 }
";
    let whole = core
        .apply(scripted::yaml(without)?)
        .all_or_nothing(Duration::from_secs(20));
    let revision = in_time("the change", whole.into_future()).await?.revision;
    scripted::entered(&prepares).await?;
    let stopped = in_time("the stop", core.stop_component("big-orders")).await;
    assert!(stopped.is_err(), "it was cut");
    let ended = in_time("its end", core.settled(revision)).await?.ended;
    assert!(matches!(ended, ChangeEnd::PutBack { .. }), "{ended:?}");
    settled(&core).await?;
    assert_eq!(model.count(Hook::SettingsChanged), 1);
    let state = scripted::state(&core, "big-orders").await?;
    assert_eq!(state, LifecycleState::Stopped);
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
