// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the random runs with snapshots, full definitions and other kinds found, on the example of
//! the other findings. Finding 32 is left here, with an `ignore`, and finding 34 has no test. A
//! fault that a brief of plan 8.2 knows already has the name of its step where a script ends at it,
//! and no test here.

use drasi_test_graph::{prelude::Data, With};

use super::{logged::logged, *};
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

// A change is carried out after its answer, so `returns` can leave before it came. That is no fault,
// and each later change goes on.
#[tokio::test]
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

/// The component has a new object and its switch is off. So it gets nothing, and begins when the
/// user sets it on.
async fn begins_when_it_is_switched_on(
    graph: &TestGraph,
    name: &str,
    orders: [u32; 2],
) -> Result<()> {
    let (core, script) = (graph.core(), graph.script(name));
    assert_eq!(state(graph, name).await?, LifecycleState::Running, "{name}");
    assert_eq!(core.component(name).await?.flow, Flow::Off, "{name}");
    let got = script.records().len();
    push(graph, [orders[0]]).await?;
    graph.settled().await?;
    assert_eq!(script.records().len(), got, "{name}");
    core.set_flow(name, Flow::On).await?;
    graph.settled().await?;
    push(graph, [orders[1]]).await?;
    graph.settled().await?;
    assert!(script.records().len() > got, "{name}");
    Ok(())
}

// After an addition without the snapshot the same command is carried out. The switch is that of the
// next object too.
#[tokio::test]
async fn g3_the_switch_of_a_component_that_is_back_and_could_not_be_built_is_set() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.save_snapshot("before-sale").await?;
    core.apply(without("big-orders")).await?;
    let no = Error::permanent("no");
    graph.script("big-orders").fail_next(Hook::Initialize, no);
    core.apply_snapshot("before-sale").await?;
    settles(&graph).await?;
    assert_eq!(
        state(&graph, "big-orders").await?,
        LifecycleState::CreationFailed
    );
    core.set_flow("big-orders", Flow::Off).await?;
    assert_eq!(core.component("big-orders").await?.flow, Flow::Off);
    core.retry_component("big-orders").await?;
    settles(&graph).await?;
    begins_when_it_is_switched_on(&graph, "big-orders", [1, 2]).await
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

// Only the new `orders` waits for the name, and `email` leaves. A graph that waits for a person is
// Settled (P12).
#[tokio::test]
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

// Here `orders` can still leave, and the graph tries it again by itself (P8).
#[tokio::test]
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

// `email` came while `big-orders` was away, and the object for its next setting cannot be built.
// So it reads `big-orders` with the object that it has, which has never run before.
#[tokio::test]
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
async fn g3_a_component_that_nobody_reads_is_back_with_its_switch() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.save_snapshot("before-sale").await?;
    for (name, flow, orders) in [
        ("big-orders", Flow::Off, [1, 2]),
        ("email", Flow::Off, [3, 4]),
        ("big-orders", Flow::Drain, [5, 6]),
        ("email", Flow::Drain, [7, 8]),
    ] {
        core.set_flow(name, flow).await?;
        core.apply(without(name)).await?;
        graph.settled().await?;
        core.apply_snapshot("before-sale").await?;
        graph.settled().await?;
        begins_when_it_is_switched_on(&graph, name, orders).await?;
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

/// The removal of `orders` comes while its second object, which a later change does not want any
/// more, is disposed: the one for that change is still to be built. The two objects of `orders` end
/// in the same moment.
async fn orders_leaves_while_its_next_object_waits(graph: &TestGraph) -> Result<()> {
    let with = |number: u32| {
        let orders = "orders: {kind: test.source/scripted, ports: {out: {buffer: 2}}";
        put(&format!(
            "sources: {{{orders}, config: {{keptSetting: {number}}}}}}}"
        ))
    };
    let (core, script) = (graph.core(), graph.script("orders"));
    let build = script.hold(Hook::Initialize);
    core.apply(with(1)?).await?;
    build.entered().await?;
    let second = script.hold(Hook::Dispose);
    core.apply(with(2)?).await?;
    second.entered().await?;
    let first = script.hold(Hook::Dispose);
    core.apply(without("orders")).await?;
    first.entered().await?;
    first.release();
    second.release();
    settles(graph).await?;
    core.apply(with(3)?).await?;
    settles(graph).await?;
    assert_eq!(state(graph, "email").await?, LifecycleState::Running);
    Ok(())
}

// T3: a component that leaves takes with it what its changes still wanted. The next object of
// `orders` was built after `orders` had left, nine times of ten, and the controller of the graph
// panicked.
#[tokio::test]
async fn t3_a_removal_ends_what_a_change_still_wants() -> Result<()> {
    for _ in 0..3 {
        orders_leaves_while_its_next_object_waits(&graph().await?).await?;
        orders_leaves_while_its_next_object_waits(&logged().await?).await?;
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
// panic.
#[tokio::test]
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

// The creation of `orders` failed for good, so only a request builds it again.
#[tokio::test]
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
