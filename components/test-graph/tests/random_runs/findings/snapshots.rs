// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the random runs with snapshots, full definitions and other kinds found, on the example of
//! the other findings. The functions `ends_…` in `run/snapshots.rs` and `checks/snapshots.rs` are
//! where the runs leave a case out. A fault that a brief of plan 8.2 knows already has the name of
//! its step there, and no test here.

use drasi_test_graph::{prelude::Data, With};

use super::*;
use crate::other_kind::with_the_other_kinds;

/// `big-orders` is kept in the graph, because its `stop` failed for good, and another one waits
/// for its name.
async fn another_waits_for_its_name(graph: &TestGraph) -> Result<()> {
    let no = Error::permanent("no");
    graph.script("big-orders").fail_next(Hook::Stop, no);
    graph.core().apply(without("big-orders")).await?;
    graph.core().apply(put(&big_orders(""))?).await?;
    Ok(())
}

// `returns` never came into the graph, which takes its removal for a fault. From then on no
// change is carried out, and the retry that would free the name ends in the old failure.
#[tokio::test]
#[ignore = "finding 24: no change is carried out any more, and no retry helps, when a component leaves that never came because a change waits for a name"]
async fn t3_a_component_that_has_not_come_yet_can_leave() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    another_waits_for_its_name(&graph).await?;
    let returns = "sources: {returns: {kind: test.source/scripted}}";
    core.apply(put(returns)?).await?;
    core.apply(without("returns")).await?;
    settles(&graph).await?;
    core.retry_component("big-orders").await?;
    settles(&graph).await?;
    assert_eq!(state(&graph, "email").await?, LifecycleState::Running);
    Ok(())
}

// The same with the one that waits for the name: the snapshot takes it away.
#[tokio::test]
#[ignore = "finding 24: no change is carried out any more, and no retry helps, when a component leaves that never came because a change waits for a name"]
async fn u25_a_snapshot_brings_back_a_component_whose_name_another_one_waits_for() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.save_snapshot("before-sale").await?;
    another_waits_for_its_name(&graph).await?;
    core.apply_snapshot("before-sale").await?;
    settles(&graph).await?;
    core.retry_component("big-orders").await?;
    settles(&graph).await?;
    assert_eq!(state(&graph, "email").await?, LifecycleState::Running);
    Ok(())
}

// Choice 37: that `orders` leaves is no change of the inputs of `big-orders`.
#[tokio::test]
#[ignore = "finding 25: a reader that gets a live setting in the change in which its sender leaves or comes back gets a new object"]
async fn uf4_a_reader_keeps_its_object_when_its_setting_comes_as_its_sender_leaves() -> Result<()> {
    let graph = graph().await?;
    let change = put(&big_orders(", liveSetting: 1"))?.remove("orders");
    graph.core().apply(change).await?;
    settles(&graph).await?;
    assert_eq!(graph.script("big-orders").count(Hook::Build), 1);
    assert_eq!(graph.script("big-orders").count(Hook::SettingsChanged), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "finding 25: a reader that gets a live setting in the change in which its sender leaves or comes back gets a new object"]
async fn uf4_a_reader_keeps_its_object_when_its_setting_comes_as_its_sender_is_back() -> Result<()>
{
    let graph = graph().await?;
    graph.core().apply(without("orders")).await?;
    settles(&graph).await?;
    let change = format!("sources:{ORDERS}{}", big_orders(", liveSetting: 1"));
    graph.core().apply(put(&change)?).await?;
    settles(&graph).await?;
    assert_eq!(graph.script("big-orders").count(Hook::Build), 1);
    assert_eq!(graph.script("big-orders").count(Hook::SettingsChanged), 1);
    Ok(())
}

// After an addition without the snapshot the same command is carried out.
#[tokio::test]
#[ignore = "finding 26: the switch of a component that a snapshot brought back and whose creation failed answers that it has left the graph"]
async fn g3_the_switch_of_a_component_that_is_back_and_could_not_be_built_is_set() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.save_snapshot("before-sale").await?;
    core.apply(without("orders")).await?;
    let no = Error::permanent("no");
    graph.script("orders").fail_next(Hook::Initialize, no);
    core.apply_snapshot("before-sale").await?;
    settles(&graph).await?;
    assert_eq!(
        state(&graph, "orders").await?,
        LifecycleState::CreationFailed
    );
    core.set_flow("orders", Flow::Off).await?;
    assert_eq!(core.component("orders").await?.flow, Flow::Off);
    Ok(())
}

/// The example, which can have another kind under a name.
async fn graph_with_other_kinds() -> Result<TestGraph> {
    let (big_orders, email) = (big_orders(""), email(""));
    let yaml = format!("version: 1\nsources:{ORDERS}{big_orders}{email}");
    let graph = with_the_other_kinds(TestGraph::from_yaml(yaml)).await?;
    graph.script("big-orders").keep(Keep::Last);
    graph.settled().await?;
    Ok(graph)
}

/// A full definition with another kind of source under the name `orders`, and these entries.
fn another_orders(entries: &str) -> Result<Request> {
    let orders = ORDERS.replace("source/scripted", "source/other");
    let yaml = format!("version: 1\nsources:{orders}{entries}");
    let definition = GraphDefinition::from_yaml(&yaml).map_err(Error::permanent)?;
    Ok(Request::replace(definition))
}

// `email` is disposed and stays in the graph, and only the retry of `orders` ends it. A graph
// that waits for a person is Settled (P12).
#[tokio::test]
#[ignore = "finding 27: when a removal fails for good in the change that gives its name to another component, the graph leaves the other removals of the change where they are and never settles"]
async fn p12_a_change_that_waits_for_a_name_and_removes_another_component_comes_to_a_rest(
) -> Result<()> {
    let graph = graph_with_other_kinds().await?;
    let no = Error::permanent("no");
    graph.script("orders").fail_next(Hook::Stop, no);
    graph.core().apply(another_orders(&big_orders(""))?).await?;
    settles(&graph).await?;
    assert!(graph.core().component("email").await.is_err());
    Ok(())
}

// Here `orders` can still leave, and the graph does not try it again by itself (P8). When both
// only leave, it does.
#[tokio::test]
#[ignore = "finding 27: when a removal fails for good in the change that gives its name to another component, the graph leaves the other removals of the change where they are and never settles"]
async fn p8_a_stop_that_can_pass_is_tried_again_while_its_change_waits_for_a_name() -> Result<()> {
    let graph = graph_with_other_kinds().await?;
    let (no, not_yet) = (Error::permanent("no"), Error::retryable("not yet"));
    graph.script("email").fail_next(Hook::Stop, no);
    graph.script("orders").fail_next(Hook::Stop, not_yet);
    let another_email = email("").replace("reaction/scripted", "reaction/other");
    let entries = format!("{}{another_email}", big_orders(""));
    graph.core().apply(another_orders(&entries)?).await?;
    settles(&graph).await?;
    assert_eq!(graph.script("orders").count(Hook::Stop), 2);
    Ok(())
}

// A reader that had read its sender before goes on with its old object and reads it (finding 21
// has the exception). This one has never had it. It is Running, and nobody is told.
#[tokio::test]
#[ignore = "finding 28: a reader that came while its sender was away, and whose next object could not be built, runs with its old object and reads nothing of the sender that comes"]
async fn g7_a_reader_with_its_old_object_reads_a_sender_that_it_never_had() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.apply(without("big-orders")).await?;
    core.apply(without("email")).await?;
    core.apply(put(&email(""))?).await?;
    graph.settled().await?;
    let no = Error::permanent("no");
    graph.script("email").fail_next(Hook::Initialize, no);
    core.apply(put(&email(", keptSetting: 1"))?).await?;
    graph.settled().await?;
    core.apply(put(&big_orders(""))?).await?;
    graph.settled().await?;
    push(&graph, 1..=2).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "email").await?, LifecycleState::Running);
    assert_eq!(graph.script("email").count(Hook::Step), 2);
    Ok(())
}

// The switch is the user's, and only a command changes it (`theSwitchIsTheUsers` in
// `graph_flow.qnt`). `big-orders` keeps it, because `email` has its place.
#[tokio::test]
#[ignore = "finding 31: a component whose switch is off, and that a snapshot brings back, has it on when no reader has kept its place"]
async fn g3_a_component_that_nobody_reads_is_back_with_its_switch() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.save_snapshot("before-sale").await?;
    for name in ["big-orders", "email"] {
        core.set_flow(name, Flow::Off).await?;
        core.apply(without(name)).await?;
        graph.settled().await?;
        core.apply_snapshot("before-sale").await?;
        graph.settled().await?;
        assert_eq!(core.component(name).await?.flow, Flow::Off, "{name}");
    }
    Ok(())
}

// P10: nothing is kept for a component that is not in the graph. `big-orders` leaves when its new
// object is there beside the old one. The first of the two to go erases the data, and the last one
// keeps what it has, also when it was the one that worked.
#[tokio::test]
#[ignore = "finding 32: a component leaves while it has two objects, and the last of them is told to keep its data"]
async fn p10_the_last_object_of_a_component_that_leaves_erases_its_data() -> Result<()> {
    for fails in [false, true] {
        let graph = graph().await?;
        let (core, script) = (graph.core(), graph.script("big-orders"));
        let change = put(&big_orders(", keptSetting: 1"))?;
        if fails {
            script.fail_next(Hook::Stop, Error::permanent("no"));
            core.apply(change).await?;
            settles(&graph).await?;
            core.apply(without("big-orders")).await?;
            settles(&graph).await?;
            core.retry_component("big-orders").await?;
        } else {
            let stop = script.hold(Hook::Stop);
            core.apply(change).await?;
            stop.entered().await?;
            core.apply(without("big-orders")).await?;
            stop.release();
        }
        settles(&graph).await?;
        let calls = script.calls();
        let ends = calls.iter().filter(|call| call.hook == Hook::Dispose);
        let told: Vec<_> = ends.map(|call| (call.object, &call.with)).collect();
        let (_, last) = told.last().expect("a dispose");
        assert_eq!(*last, &With::Dispose(Data::Erase), "{told:?}");
    }
    Ok(())
}

/// `email` is kept in the graph, because its `stop` failed for good, and the change that brings
/// another one waits for its name.
async fn a_change_waits_for_the_name_of_email(graph: &TestGraph) -> Result<()> {
    let no = Error::permanent("no");
    graph.script("email").fail_next(Hook::Stop, no);
    graph.core().apply(without("email")).await?;
    graph.core().apply(put(&email(""))?).await?;
    settles(graph).await
}

// The clean-up of `orders` waits for a request, and this is the one that `needs_fixing` names (P8,
// P13). `requestCleanupAgain` of the model asks only whether that clean-up is stalled, also after a
// panic. Without the change that waits, `stop` is called again.
#[tokio::test]
#[ignore = "finding 27: while a change waits for a name, the retry of another component is not carried out, and the answer is the old failure"]
async fn p8_a_kept_removal_is_tried_again_while_a_change_waits_for_another_name() -> Result<()> {
    let graph = graph().await?;
    let no = Error::permanent("no");
    graph.script("orders").fail_next(Hook::Stop, no);
    graph.core().apply(without("orders")).await?;
    a_change_waits_for_the_name_of_email(&graph).await?;
    let answer = graph.core().retry_component("orders").await;
    assert_eq!(graph.script("orders").count(Hook::Stop), 2, "{answer:?}");
    Ok(())
}

// It is the same for a component whose object is damaged. Only a retry that starts the same object
// again, or that builds one for a setting, is carried out.
#[tokio::test]
#[ignore = "finding 27: while a change waits for a name, the retry of another component is not carried out, and the answer is the old failure"]
async fn p9_a_failed_creation_is_tried_again_while_a_change_waits_for_a_name() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.apply(without("orders")).await?;
    settles(&graph).await?;
    let no = Error::permanent("no");
    graph.script("orders").fail_next(Hook::Initialize, no);
    core.apply(put(&format!("sources:{ORDERS}"))?).await?;
    a_change_waits_for_the_name_of_email(&graph).await?;
    assert_eq!(
        state(&graph, "orders").await?,
        LifecycleState::CreationFailed
    );
    let answer = core.retry_component("orders").await;
    assert_eq!(graph.script("orders").count(Hook::Build), 3, "{answer:?}");
    Ok(())
}

// The failure of `orders` can pass, and the graph starts it again by itself (P8).
#[tokio::test]
#[ignore = "finding 27: while a change waits for a name, a component whose failure can pass is not started again, and the graph never settles"]
async fn p8_a_component_whose_failure_can_pass_starts_again_while_a_change_waits_for_a_name(
) -> Result<()> {
    let graph = graph().await?;
    a_change_waits_for_the_name_of_email(&graph).await?;
    let orders = graph.script("orders");
    orders.fail_next(Hook::Run, Error::retryable("not yet"));
    let starts = async {
        while orders.count(Hook::Start) < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let starts = tokio::time::timeout(Duration::from_secs(3), starts).await;
    assert!(starts.is_ok(), "{}", state(&graph, "orders").await?);
    settles(&graph).await
}
