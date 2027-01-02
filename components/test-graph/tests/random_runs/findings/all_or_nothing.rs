// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the random runs with all-or-nothing changes found, on the example of the other findings.

use super::*;
use crate::other_kind::with_the_other_kinds;

// Unit 20, 33: a failure, the time limit or a withdrawal puts a change back, and nothing else does.
// Here the snapshot brings `big-orders` back with its ID before the graph has carried its removal
// out.
#[tokio::test]
async fn u33_a_snapshot_brings_back_a_component_that_still_leaves() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    core.save_snapshot("before-sale").await?;
    core.apply(without("big-orders")).await?;
    let snapshot = core.apply_snapshot("before-sale");
    let revision = snapshot.all_or_nothing(WAIT).await?.revision;
    let ended = core.settled(revision).await?.ended;
    assert_eq!(ended, ChangeEnd::Applied);
    assert_eq!(state(&graph, "email").await?, LifecycleState::Running);
    Ok(())
}

// Unit 33: a wait puts nothing back. Here the new `big-orders` waits for its name, which the old one
// has until a person has its `stop` called again.
#[tokio::test]
async fn u33_a_change_waits_for_a_name_that_is_not_free() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let no = Error::permanent("no");
    graph.script("big-orders").fail_next(Hook::Stop, no);
    core.apply(without("big-orders")).await?;
    settles(&graph).await?;
    let next = put(&format!("{}{}", big_orders(""), email(", setting: 1")))?;
    let revision = core.apply(next).all_or_nothing(WAIT).await?.revision;
    core.retry_component("big-orders").await?;
    let ended = core.settled(revision).await?.ended;
    assert_eq!(ended, ChangeEnd::Applied);
    Ok(())
}

// Unit 55: what had failed before does not fail the change. The object for a new setting of
// `big-orders` could not be built, and `orders` has left. Then `orders` comes back, all or nothing.
// It is put back, and the cause is that earlier failure of `big-orders`.
#[tokio::test]
#[ignore = "finding 53: an object that could not be built before puts a later change back"]
async fn u55_an_object_that_could_not_be_built_before_puts_nothing_back() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    let no = Error::permanent("no");
    graph.script("big-orders").fail_next(Hook::Initialize, no);
    core.apply(put(&big_orders(", keptSetting: 1"))?).await?;
    graph.settled().await?;
    core.apply(without("orders")).await?;
    graph.settled().await?;
    let comes_back = put(&format!("sources:{ORDERS}"))?;
    let revision = core.apply(comes_back).all_or_nothing(WAIT).await?.revision;
    let ended = core.settled(revision).await?.ended;
    assert_eq!(ended, ChangeEnd::Applied);
    Ok(())
}

// G9, unit 54: `big-orders` was too slow, and `orders` has left. One change, all or nothing, brings
// `orders` back and gives `big-orders` a live setting, so a new object of it begins. The start of
// `orders` fails, and the change is put back. `big-orders` has its object from before and is Blocked,
// and its error is gone, although nobody has started it. When the change is put back before that new
// object begins, the error is still there.
#[tokio::test]
#[ignore = "finding 54: a put-back takes the error of a slow reader away when a new object of it had begun"]
async fn g9_a_put_back_leaves_the_error_of_a_slow_reader() -> Result<()> {
    let graph = graph().await?;
    let core = graph.core();
    big_orders_is_too_slow(&graph).await?;
    core.apply(without("orders")).await?;
    graph.settled().await?;
    let no = Error::permanent("no");
    graph.script("orders").fail_next(Hook::Start, no);
    let live = big_orders(", liveSetting: 1");
    let comes_back = put(&format!("sources:{ORDERS}{live}"))?;
    let revision = core.apply(comes_back).all_or_nothing(WAIT).await?.revision;
    let ended = core.settled(revision).await?.ended;
    assert!(matches!(ended, ChangeEnd::PutBack { .. }), "{ended:?}");
    assert_eq!(state(&graph, "big-orders").await?, LifecycleState::Failed);
    Ok(())
}

// Unit 53: while a change is open, DrasiLib refuses every other definition and says that a change is in
// progress. Here the open change brings another kind of `email`, and a partial definition names `email`
// with the kind from before. It is refused for that entry, and names a component that its host may not
// know. When the change is put back, the same definition is right.
#[tokio::test]
#[ignore = "finding 59: a definition that does not fit the open change is refused for its entry, and not with ChangeInProgress"]
async fn u53_a_definition_that_does_not_fit_the_open_change_is_told_of_it() -> Result<()> {
    let yaml = format!("version: 1\nsources:{ORDERS}{}", big_orders(""));
    let graph = with_the_other_kinds(TestGraph::from_yaml(yaml)).await?;
    graph.settled().await?;
    let core = graph.core();
    // The change waits for this step.
    let gate = graph.script("big-orders").hold_step();
    push(&graph, [1]).await?;
    gate.entered().await?;
    let another = email("").replace("test.reaction/scripted", "test.reaction/other");
    let comes = put(&format!("{}{another}", big_orders(", keptSetting: 1")))?;
    let revision = core.apply(comes).all_or_nothing(WAIT).await?.revision;
    let answer = core.apply(put(&email(""))?).await;
    gate.release();
    assert!(
        matches!(answer, Err(drasi_lib::DrasiError::ChangeInProgress { open }) if open == revision),
        "{answer:?}"
    );
    Ok(())
}
