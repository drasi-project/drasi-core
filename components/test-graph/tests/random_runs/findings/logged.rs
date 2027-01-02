// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the random runs on a logged graph found, on the example of the other findings.

use super::*;
use crate::{
    graphs::{CURBSIDE_PICKUP, GETTING_STARTED, WITH_A_WINDOW},
    script::{script, Fails, How, Words, Write},
};
use drasi_lib::management::ChangeStop;
use drasi_test_graph::{prelude::Data, With};

/// The graph of the other findings, with its log in `disk`.
pub(super) async fn logged() -> Result<TestGraph> {
    let (big_orders, email) = (big_orders(""), email(""));
    let yaml = format!("version: 1\nsources:{ORDERS}{big_orders}{email}");
    let graph = TestGraph::from_yaml(yaml).logged().not_started().await?;
    graph.script("big-orders").keep(Keep::Last);
    graph.start().await?;
    Ok(graph)
}

/// The graph of a tutorial with its log.
fn with_a_log(graph: Graph) -> Graph {
    Graph {
        is_logged: true,
        ..graph
    }
}

/// The lines come to their end, and to none of the findings.
fn ends_well(graph: &Graph, seed: u64, lines: &[Line]) {
    let ended = crate::one_script(graph, seed, lines);
    let ended = ended.unwrap_or_else(|failed| panic!("{}", failed.text));
    assert_eq!(ended.known, None, "it has come to a finding");
}

// G9, LG6: a reader that was too slow is Failed until somebody starts it, also in the next process.
// Here another `orders` has come under the name. The next process empties the data of `big-orders`,
// because another sender gave it, and the error goes with the data: `big-orders` loads again and
// runs, and nobody is told.
#[tokio::test]
#[ignore = "finding 42: the next process forgets that a reader was too slow, when a sender of it is another one by then"]
async fn lg6_a_reader_that_was_too_slow_is_failed_again_in_the_next_process() -> Result<()> {
    let graph = logged().await?;
    big_orders_is_too_slow(&graph).await?;
    graph.core().apply(without("orders")).await?;
    settles(&graph).await?;
    graph
        .core()
        .apply(put(&format!("sources:{ORDERS}"))?)
        .await?;
    settles(&graph).await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    // The start of the next process tells what needs fixing.
    let _ = graph.restart().await;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    Ok(())
}

// P12: a request has an answer. `messages-with-location` reads `all-messages` and
// `location-tracker`, and was too slow. `all-messages` is stopped, and `my-postgres` begins again, so
// `all-messages` has no state to give before its next start. `messages-with-location` is started
// then: it is Running and waits for that state. It is a matter of the moment, so it is done often.
#[test]
fn p12_a_start_has_an_answer_while_a_sender_has_no_state() {
    let graph = with_a_log(GETTING_STARTED);
    let of = |name: &str| graph.place(name).expect("a component of Getting Started");
    let (sender, reader) = (of("all-messages"), of("messages-with-location"));
    let lines = [
        Line::Hold(reader),
        Line::Push {
            source: of("my-postgres"),
            writes: (0..5).map(Write::Put).collect(),
            apart: false,
        },
        Line::Release,
        Line::Rest,
        Line::Stop(sender),
        Line::Change(vec![(of("my-postgres"), Edit::Setting)]),
        Line::Rest,
        Line::Start(reader),
        Line::Rest,
    ];
    for seed in 0..12 {
        ends_well(&graph, seed, &lines);
    }
}

// P13: what needs fixing says why a component does not run. The process ends within a change that
// gives `email` another live setting. The next process builds `email` with it, and the build fails.
#[tokio::test]
async fn p13_a_failed_build_keeps_its_cause_after_a_live_change_that_a_crash_cut() -> Result<()> {
    let graph = logged().await?;
    let (disk, script) = (graph.script("disk"), graph.script("email"));
    let gate = script.hold(Hook::SettingsChanged);
    disk.crash_after_write(3);
    let change = put(&email(", liveSetting: 1"))?.remove("orders");
    let change = graph.core().apply(change);
    let _ = tokio::time::timeout(Duration::from_millis(300), change).await;
    gate.release();
    disk.wait_crash().await?;
    script.fail_next(Hook::Build, Error::permanent("no such room"));
    // The start of the next process tells what needs fixing.
    let _ = graph.restart().await;
    settles(&graph).await?;
    let causes = format!("{:?}", graph.core().needs_fixing().await?);
    assert!(causes.contains("no such room"), "{causes}");
    Ok(())
}

// G7, P13: every wait has a cause. `all-messages` and `inactive-senders` read `my-postgres`. It leaves
// and another one comes, and the `stop` of `inactive-senders` fails meanwhile. After its retry
// `inactive-senders` begins again with the new `my-postgres`.
#[test]
fn g7_a_reader_whose_stop_failed_begins_again_with_another_sender() {
    let graph = with_a_log(GETTING_STARTED);
    let of = |name: &str| graph.place(name).expect("a component of Getting Started");
    let lines = [
        Line::Fail(of("inactive-senders"), Hook::Stop, Fails::ForGood),
        Line::Change(vec![(of("my-postgres"), Edit::Remove)]),
        Line::Change(vec![(of("my-postgres"), Edit::Add)]),
    ];
    ends_well(&graph, 0, &lines);
}

// G9: a reader that was too slow is Failed until somebody starts it. `pickup-state` was too slow, the
// process ended, and later another `retail-ops` came under the name. Then `pickup-state` runs again,
// and nobody has started it. Finding 42 is the same in the moment in which the next process begins.
// The small graph does not show it, so this is the script of a seed.
#[test]
#[ignore = "finding 46: after an end of the process, a reader that was too slow runs again without a start"]
fn g9_a_reader_that_was_too_slow_waits_for_its_start_in_the_next_process_too() {
    let graph = with_a_log(CURBSIDE_PICKUP);
    ends_well(&graph, 329, &script(&graph, 329, 60, Words::Crashes));
}

// P5, UF4: a reader keeps its object when its sender comes again. `pod-containers` waits for a `k8s`.
// When one comes, it gets a new object. It needs an end of the process before, in the middle of an
// all-or-nothing change that removes `k8s`.
#[test]
#[ignore = "finding 47: after an end of the process, a reader gets a new object when its sender comes again"]
fn uf4_a_reader_keeps_its_object_in_the_next_process_too() {
    let graph = with_a_log(WITH_A_WINDOW);
    let of = |name: &str| {
        graph
            .place(name)
            .expect("a component of High Risk Containers")
    };
    let removes = || Box::new(Line::Change(vec![(of("k8s"), Edit::Remove)]));
    let whole = How {
        all_or_nothing: Some(20),
        stop: None,
    };
    let at_once = How {
        all_or_nothing: None,
        stop: Some(ChangeStop::StopAtOnce),
    };
    let lines = [
        Line::Fail(of("k8s"), Hook::Stop, Fails::ForGood),
        Line::Crash {
            write: 2,
            is_stored: false,
        },
        Line::Fail(of("k8s"), Hook::Initialize, Fails::ForGood),
        Line::With(whole, removes()),
        Line::Withdraw,
        Line::Push {
            source: of("devops"),
            writes: vec![Write::Delete(5), Write::Put(2)],
            apart: false,
        },
        Line::With(at_once, removes()),
        Line::Rest,
        Line::Change(vec![(of("k8s"), Edit::Add)]),
    ];
    ends_well(&graph, 329, &lines);
}

// P13, G9: the fix that the graph names helps. `big-orders` was too slow. Its `orders` leaves and
// another one comes, twice. The error is for the input, whoever sends on it, and a start ends it.
#[tokio::test]
async fn p13_a_start_helps_when_a_sender_came_again_twice() -> Result<()> {
    let graph = logged().await?;
    big_orders_is_too_slow(&graph).await?;
    for _ in 0..2 {
        graph.core().apply(without("orders")).await?;
        settles(&graph).await?;
        graph
            .core()
            .apply(put(&format!("sources:{ORDERS}"))?)
            .await?;
        settles(&graph).await?;
    }
    graph.core().start_component("big-orders").await?;
    settles(&graph).await?;
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Running);
    Ok(())
}

// LG3, LG4: the next process goes on with the data of each component that is in the graph. The first
// `stop` of `big-orders` fails, so it still leaves when a snapshot brings it back with its ID.
#[tokio::test]
async fn lg3_a_component_that_still_left_keeps_its_data_in_the_next_process() -> Result<()> {
    let graph = logged().await?;
    push(&graph, 1..=2).await?;
    settles(&graph).await?;
    let script = graph.script("big-orders");
    graph.core().save_snapshot("before-sale").await?;
    script.fail_next(Hook::Stop, Error::retryable("not yet"));
    graph.core().apply(without("big-orders")).await?;
    graph.core().apply_snapshot("before-sale").await?;
    settles(&graph).await?;
    let loads = script.count(Hook::DataEnd);
    graph.restart().await?;
    settles(&graph).await?;
    assert_eq!(script.count(Hook::DataEnd), loads, "it loads again");
    Ok(())
}

// P10, LG3: what a component has goes with its removal, in the graph and outside of it. `big-orders`
// could not be built in this process, and is removed. So the graph builds an object only to erase what
// it has left. A snapshot brings `big-orders` back at once. Its log is empty then, and it begins again.
// But that object was told to keep, so what `big-orders` has outside the graph is still there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "finding 50: a component without an object is removed and comes back at once: its log is erased, and what it has outside is kept"]
async fn p10_what_a_component_has_outside_goes_with_its_log() -> Result<()> {
    let graph = logged().await?;
    push(&graph, 1..=2).await?;
    settles(&graph).await?;
    let script = graph.script("big-orders");
    script.fail_next(Hook::Initialize, Error::permanent("no such room"));
    let _ = graph.restart().await;
    settles(&graph).await?;
    let core = graph.core();
    let mark = script.calls().len();
    core.save_snapshot("before-sale").await?;
    core.apply(without("big-orders")).await?;
    core.apply_snapshot("before-sale").stop_at_once().await?;
    settles(&graph).await?;
    let has_its_log = core.component_metrics("big-orders").await?.outputs[0].sent > 0;
    let calls = script.calls();
    let told = calls[mark..].iter().find(|it| it.hook == Hook::Dispose);
    let is_kept = told.expect("a dispose").with == With::Dispose(Data::Keep);
    assert_eq!(is_kept, has_its_log, "both stay, or both go");
    Ok(())
}

// P13: the fix that the graph names helps. The `stop` of `big-orders` fails while it is removed, and a
// snapshot brings it back with another setting. Then its new object is never added: "`big-orders` has
// an object", and no retry helps. In memory it gets its object.
#[tokio::test]
async fn p13_a_retry_helps_a_component_that_came_back_with_another_setting() -> Result<()> {
    let graph = logged().await?;
    let (core, script) = (graph.core(), graph.script("big-orders"));
    core.save_snapshot("before-sale").await?;
    core.apply(put(&big_orders(", setting: 1"))?).await?;
    settles(&graph).await?;
    script.fail_next(Hook::Stop, Error::permanent("stuck"));
    core.apply(without("big-orders")).await?;
    settles(&graph).await?;
    core.apply_snapshot("before-sale").await?;
    settles(&graph).await?;
    for _ in 0..3 {
        let _ = core.retry_component("big-orders").await;
        settles(&graph).await?;
    }
    let causes = core.needs_fixing().await?;
    assert!(causes.is_empty(), "{causes:?}");
    Ok(())
}
