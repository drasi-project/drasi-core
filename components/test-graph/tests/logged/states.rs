// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The states of the components of a logged graph, its changes and its crashes (LG1 to LG6).

use std::collections::BTreeSet;

use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt as _},
    management::Request,
    status::{Flow, Problem},
};
use drasi_test_graph::{prelude::*, With, WAIT};
use tokio::{
    time::{sleep, timeout},
    try_join,
};

use crate::{
    a_moment, counts, is_too_slow, merges, order, sends, shop, started, started_as, state,
};

/// The store is at work with the stop when the order comes.
#[tokio::test]
async fn lg1_a_stop_goes_onto_the_line_before_every_later_step() -> Result<()> {
    let graph = started(0).await?;
    sends(&graph, "1").await?;
    let gate = graph.script("disk").hold_write();
    let stops = async { Ok(graph.core().stop_component("email").await?) };
    let sends_then = async {
        gate.entered().await?;
        graph.send("orders", order("2")).await
    };
    let releases = async {
        gate.entered().await?;
        a_moment().await;
        gate.release();
        Ok(())
    };
    try_join!(stops, sends_then, releases)?;
    graph.settled().await?;
    assert_eq!(graph.script("big-orders").records().len(), 2);
    assert_eq!(counts(&graph, "email"), [1]);

    graph.core().start_component("email").await?;
    graph.settled().await?;
    assert_eq!(counts(&graph, "email"), [1, 2]);
    Ok(())
}

/// The epoch and the number of each record that `email` got, each once.
fn positions(graph: &TestGraph) -> Vec<(u64, u64)> {
    let records = graph.script("email").records();
    let position = records.iter().map(|record| record.id().position());
    let mut positions: Vec<_> = position.map(|it| (it.epoch(), it.number())).collect();
    positions.dedup();
    positions
}

fn is_one_line(positions: &[(u64, u64)]) -> bool {
    let mut pairs = positions.windows(2);
    pairs.all(|pair| pair[0].0 == pair[1].0 && pair[0].1 + 1 == pair[1].1)
}

const BIG_ORDERS: &str = "
version: 1
continuousModels:
  big-orders:
    { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders], config: { keptSetting: 1 } }
";

#[tokio::test]
async fn lg2_a_new_object_goes_on_with_the_data() -> Result<()> {
    let graph = started(0).await?;
    let big_orders = graph.script("big-orders");
    sends(&graph, "1").await?;
    merges(&graph, BIG_ORDERS).await?;
    graph.settled().await?;
    sends(&graph, "2").await?;
    assert_eq!(big_orders.count(Hook::Build), 2);

    big_orders.fail_step(1, Error::permanent("no"));
    sends(&graph, "3").await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    graph.core().start_component("big-orders").await?;
    graph.settled().await?;
    graph.restart().await?;
    sends(&graph, "4").await?;
    assert_eq!(counts(&graph, "email"), [1, 2, 3, 4]);
    assert!(is_one_line(&positions(&graph)), "{:?}", positions(&graph));
    Ok(())
}

/// Only what left the graph begins again.
#[tokio::test]
async fn lg3_only_a_removal_erases() -> Result<()> {
    for restarts in [false, true] {
        let graph = started(0).await?;
        sends(&graph, "1").await?;
        graph.core().stop_component("big-orders").await?;
        graph.core().start_component("big-orders").await?;
        graph.settled().await?;
        sends(&graph, "2").await?;
        assert_eq!(counts(&graph, "email"), [1, 2]);
        assert!(is_one_line(&positions(&graph)), "{:?}", positions(&graph));

        graph.core().remove_component("big-orders").await?;
        graph.settled().await?;
        if restarts {
            let error = graph.restart().await.expect_err("`email` has no sender");
            assert!(error.to_string().contains("big-orders"), "{error}");
        }
        merges(&graph, BIG_ORDERS).await?;
        graph.settled().await?;
        sends(&graph, "3").await?;
        assert_eq!(counts(&graph, "email"), [1, 2, 1], "{restarts}");
        let records = graph.script("email").records();
        let ids: BTreeSet<_> = records.iter().map(|it| it.id().to_string()).collect();
        assert_eq!(ids.len(), 3, "no id comes twice: {ids:?}");
    }
    Ok(())
}

/// The `keptSetting` with which the last object of the component was built.
fn setting(graph: &TestGraph, component: &str) -> Option<serde_json::Value> {
    let calls = graph.script(component).calls().into_iter().rev();
    let mut settings = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => Some(settings.kept_setting),
        _ => None,
    });
    settings.next()?
}

const AUDIT: &str = "
version: 1
reactions:
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// Ends the process at the next write, which is an order.
async fn crashes(graph: &TestGraph) -> Result<()> {
    graph.script("disk").crash_at_write(1);
    let lost = graph.send("orders", order("lost")).await;
    assert!(lost.is_err());
    graph.restart().await
}

/// `email` has failed in its `start`, and `audit` waits for its next try.
#[tokio::test]
async fn lg4_a_crash_ends_every_failure_on_record() -> Result<()> {
    let graph = started(0).await?;
    let (email, audit) = (graph.script("email"), graph.script("audit"));
    graph.core().stop_component("email").await?;
    email.fail_next(Hook::Start, Error::permanent("no"));
    assert!(graph.core().start_component("email").await.is_err());
    for _ in 1..=3 {
        audit.fail_next(Hook::Start, Error::retryable("not yet"));
    }
    merges(&graph, AUDIT).await?;
    audit.wait_count(Hook::Start, 1).await?;
    let have_failed = async {
        for name in ["email", "audit"] {
            while state(&graph, name).await? != LifecycleState::Failed {
                tokio::task::yield_now().await;
            }
        }
        Ok::<_, Error>(())
    };
    let waited = tokio::time::timeout(WAIT, have_failed).await;
    waited.map_err(|_| Error::permanent("`audit` has not failed"))??;

    audit.clear(Hook::Start);
    crashes(&graph).await?;
    for name in ["email", "audit"] {
        assert_eq!(
            state(&graph, name).await?,
            LifecycleState::Running,
            "{name}"
        );
    }
    sends(&graph, "1").await?;
    assert_eq!(counts(&graph, "email"), [1]);
    assert_eq!(counts(&graph, "audit"), [1]);
    Ok(())
}

/// One write fails, and the process lives on. A program that has a results view reads its rows again
/// when the store is back: the orders from before, and those that come then.
#[tokio::test]
async fn l4_a_results_view_goes_on_after_a_write_that_failed() -> Result<()> {
    let graph = started(0).await?;
    let core = graph.core();
    let view = core.add_results_view("all-orders", ["orders"]).await?;
    let of = |total: i64| Change::insert(Node::new("Order", total.to_string()).set("total", total));
    let totals = async || -> Result<BTreeSet<i64>> {
        let rows: Vec<serde_json::Value> = timeout(WAIT, view.rows()).await??;
        Ok(rows
            .iter()
            .filter_map(|row| row["total"].as_i64())
            .collect())
    };
    graph.send("orders", of(100)).await?;
    graph.settled().await?;
    assert_eq!(totals().await?, BTreeSet::from([100]));
    graph.script("disk").fail_write(1);
    assert!(graph.send("orders", of(200)).await.is_err());

    let comes_back = async {
        while state(&graph, "all-orders").await? != LifecycleState::Running {
            sleep(Duration::from_millis(10)).await;
        }
        totals().await
    };
    assert_eq!(timeout(WAIT, comes_back).await??, BTreeSet::from([100]));
    graph.send("orders", of(300)).await?;
    graph.settled().await?;
    assert_eq!(totals().await?, BTreeSet::from([100, 300]));
    assert_eq!(counts(&graph, "email"), [1, 2]);
    Ok(())
}

/// Each request is accepted, and the process ends before the store has a write of it.
#[tokio::test]
async fn lg5_an_accepted_request_holds_over_a_crash() -> Result<()> {
    let graph = started(0).await?;
    let disk = graph.script("disk");
    disk.crash_at_write(1);
    merges(&graph, AUDIT).await?;
    disk.wait_crash().await?;
    graph.restart().await?;
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Running);
    sends(&graph, "1").await?;
    assert_eq!(counts(&graph, "audit"), [1]);

    disk.crash_at_write(1);
    graph.core().set_flow("audit", Flow::Off).await?;
    disk.wait_crash().await?;
    graph.restart().await?;
    assert_eq!(graph.core().component("audit").await?.flow, Flow::Off);
    sends(&graph, "2").await?;
    assert_eq!(counts(&graph, "audit"), [1]);
    graph.core().set_flow("audit", Flow::On).await?;
    graph.settled().await?;
    assert_eq!(counts(&graph, "audit"), [1, 2]);

    disk.crash_at_write(1);
    graph.core().remove_component("email").await?;
    disk.wait_crash().await?;
    graph.restart().await?;
    assert!(graph.core().component("email").await.is_err());
    sends(&graph, "3").await?;
    assert_eq!(counts(&graph, "audit"), [1, 2, 3]);
    assert_eq!(counts(&graph, "email"), [1, 2]);

    disk.crash_at_write(1);
    merges(&graph, BIG_ORDERS).await?;
    disk.wait_crash().await?;
    graph.restart().await?;
    assert_eq!(setting(&graph, "big-orders"), Some(json!(1)));
    sends(&graph, "4").await?;
    assert_eq!(counts(&graph, "audit"), [1, 2, 3, 4]);
    Ok(())
}

const EMAIL: &str = "
version: 1
reactions:
  email:
    { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders], config: { keptSetting: 1 } }
";

/// The process ends within a change that removes `audit` and gives `email` another live setting. The
/// store has the change, and not its end.
async fn ends_while_email_gets_a_setting(graph: &TestGraph) -> Result<()> {
    merges(graph, AUDIT).await?;
    graph.settled().await?;
    let gets_it = graph.script("email").hold(Hook::SettingsChanged);
    let change = EMAIL.replace("keptSetting", "liveSetting");
    let change = Request::merge(GraphDefinition::from_yaml(&change)?);
    graph.core().apply(change.remove("audit")).await?;
    gets_it.entered().await?;
    graph.script("disk").crash_at_write(1);
    assert!(graph.send("orders", order("lost")).await.is_err());
    gets_it.release();
    Ok(())
}

/// `email` runs, and was built with the setting of the change. Only the first process gave it to an
/// object.
async fn email_has_its_setting(graph: &TestGraph) -> Result<()> {
    timeout(WAIT, graph.settled()).await??;
    assert_eq!(state(graph, "email").await?, LifecycleState::Running);
    let email = graph.script("email");
    let built = email
        .calls()
        .into_iter()
        .filter_map(|call| match call.with {
            With::Build { settings, .. } => Some(settings.live_setting),
            _ => None,
        });
    assert_eq!(built.last().flatten(), Some(json!(1)));
    assert_eq!(email.count(Hook::SettingsChanged), 1);
    sends(graph, "1").await?;
    assert_eq!(counts(graph, "email"), [1]);
    Ok(())
}

/// What needs fixing is why `email` could not be built.
#[tokio::test]
async fn p13_a_build_that_fails_after_a_crash_says_why() -> Result<()> {
    for hook in [Hook::Build, Hook::Initialize] {
        let graph = started(0).await?;
        ends_while_email_gets_a_setting(&graph).await?;
        let email = graph.script("email");
        email.fail_next(hook, Error::permanent("no mail server"));
        let began = timeout(WAIT, graph.restart()).await?;
        let error = began.expect_err("`email` is not built").to_string();
        assert!(error.contains("no mail server"), "{error}");
        let causes = graph.core().needs_fixing().await?;
        let of_email: Vec<_> = causes
            .iter()
            .map(|it| (&it.component[..], &it.problem))
            .collect();
        let [("email", Problem::CreationFailed { cause })] = &of_email[..] else {
            panic!("{causes:?}");
        };
        assert!(cause.contains("no mail server"), "{cause}");

        graph.core().retry_component("email").await?;
        email_has_its_setting(&graph).await?;
    }
    Ok(())
}

/// The data of `audit` is still to be erased when the next process starts, and that comes before the
/// store has `email` as changed.
#[tokio::test]
async fn p12_a_start_after_a_crash_has_an_end_while_data_is_erased() -> Result<()> {
    let graph = started(0).await?;
    ends_while_email_gets_a_setting(&graph).await?;
    let [audit, email] = ["audit", "email"].map(|name| graph.script(name).hold(Hook::Initialize));
    let builds = async {
        for is_built in [&audit, &email] {
            is_built.entered().await?;
            a_moment().await;
            is_built.release();
            a_moment().await;
        }
        Ok(())
    };
    let begins = async { timeout(WAIT, graph.restart()).await? };
    try_join!(begins, builds)?;
    email_has_its_setting(&graph).await
}

/// The next process comes to the change while `email` is built, or waits for the build of a sender.
#[tokio::test]
async fn p12_a_slow_build_after_a_crash_has_an_end() -> Result<()> {
    for slow in ["email", "big-orders", "orders"] {
        let graph = started(0).await?;
        ends_while_email_gets_a_setting(&graph).await?;
        let is_built = graph.script(slow).hold(Hook::Initialize);
        let builds = async {
            is_built.entered().await?;
            a_moment().await;
            is_built.release();
            Ok(())
        };
        let begins = async { timeout(WAIT, graph.restart()).await? };
        try_join!(begins, builds)?;
        email_has_its_setting(&graph).await?;
    }
    Ok(())
}

/// `email` is in error for a place that it has lost. Only a start by a person and a removal end
/// that.
#[tokio::test]
async fn lg6_a_reader_that_lost_its_place_is_failed_again() -> Result<()> {
    let room_for_two = "inputs: [orders], ports: { out: { buffer: 2 } } }";
    let shop = shop("stepsBehind: 0", "").replace("inputs: [orders] }", room_for_two);
    for ends_by_a_start in [true, false] {
        let graph = started_as(&shop).await?;
        let step = graph.script("email").hold_step();
        for id in ["1", "2", "3", "4"] {
            graph.send("orders", order(id)).await?;
        }
        step.entered().await?;
        graph.script("big-orders").wait_records(4).await?;
        step.release();
        graph.settled().await?;
        is_too_slow(&graph, "email").await?;

        let restarted = graph.restart().await;
        assert!(restarted.is_err(), "the graph needs fixing");
        is_too_slow(&graph, "email").await?;
        merges(&graph, EMAIL).await?;
        graph.settled().await?;
        is_too_slow(&graph, "email").await?;

        if ends_by_a_start {
            graph.core().start_component("email").await?;
        } else {
            graph.core().remove_component("email").await?;
            merges(&graph, EMAIL).await?;
        }
        graph.settled().await?;
        assert_eq!(state(&graph, "email").await?, LifecycleState::Running);
        sends(&graph, "5").await?;
        assert_eq!(counts(&graph, "email"), [5]);
    }
    Ok(())
}
