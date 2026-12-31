// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source sends what the test tells it to, and its `run` is scripted.

use drasi_contracts::contract::{prelude::*, testing::LoneComponent};
use drasi_scripted_components::*;
use futures_util::{poll, FutureExt};
use std::{panic::AssertUnwindSafe, pin::pin};

use crate::{lone, none, order, text};

#[tokio::test]
async fn a_push_goes_to_the_port_that_the_test_names() -> Result<()> {
    let settings = serde_json::json!({ "outputs": ["orders", "lines"] });
    let (lone, orders) = lone::<ScriptedSource>(settings).await?;
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());

    orders.push("lines", order("1", 10)).await?;
    let out = orders.outputs().await?;
    out.push("orders", order("2", 20))
        .and("lines", order("3", 30))
        .with_state("last", 3)
        .await?;

    assert_eq!(lone.side().sent("orders"), [order("2", 20)]);
    assert_eq!(lone.side().sent("lines"), [order("1", 10), order("3", 30)]);
    assert_eq!(lone.state().get("last").await?, Some(3));
    let refused = orders.push("other", order("4", 40)).await;
    assert!(matches!(refused, Err(PushError::NoSuchPort { port }) if port == "other"));
    Ok(())
}

#[tokio::test]
async fn f3_the_test_sees_the_refusal_of_a_push() -> Result<()> {
    let (lone, orders) = lone::<ScriptedSource>(none()).await?;
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());
    lone.side().switch_off("maintenance");
    let refused = orders.push("out", order("1", 10)).await;
    assert!(matches!(refused, Err(PushError::SwitchedOff(why)) if why == "maintenance"));
    assert!(poll!(run.as_mut()).is_pending());
    Ok(())
}

#[tokio::test]
async fn a_push_waits_for_the_first_run() -> Result<()> {
    let (lone, orders) = lone::<ScriptedSource>(none()).await?;
    let mut push = pin!(orders.push("out", order("1", 10)));
    assert!(poll!(push.as_mut()).is_pending());
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());
    push.await?;
    assert_eq!(lone.side().sent("out"), [order("1", 10)]);
    Ok(())
}

/// A component is Running a moment before its `run` is called, and a script that pushed then
/// would push with the `Outputs` of the start before.
#[tokio::test]
async fn a_script_knows_whether_the_run_of_this_start_has_begun() -> Result<()> {
    let (mut lone, orders) = lone::<ScriptedSource>(none()).await?;
    for _ in 0..2 {
        assert!(!orders.has_begun_to_run());
        {
            let mut waits = pin!(orders.wait_run());
            assert!(poll!(waits.as_mut()).is_pending());
            let mut run = pin!(lone.run());
            assert!(poll!(run.as_mut()).is_pending());
            waits.await?;
        }
        assert!(orders.has_begun_to_run());
        lone.stop(StopMode::Drain).await?;
        assert!(!orders.has_begun_to_run());
        lone.start().await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_push_to_a_source_that_does_not_run_is_refused() -> Result<()> {
    let (_lone, orders) = lone::<ScriptedSource>(none()).await?;
    let refused = orders.push("out", order("1", 10)).await;
    assert!(matches!(refused, Err(PushError::NotRunning)));
    Ok(())
}

#[tokio::test]
async fn f3_a_refusal_inside_run_ends_run_and_the_record_goes_at_the_next() -> Result<()> {
    let (lone, orders) = lone::<ScriptedSource>(none()).await?;
    orders.push_in_run("out", order("1", 10));
    lone.side().switch_off("maintenance");
    lone.run().await?; // the graph calls it again
    assert_eq!(lone.side().calls(), []);

    lone.side().switch_on();
    lone.run_until("out", 1).await?;
    assert_eq!(lone.side().sent("out"), [order("1", 10)]);
    assert_eq!(orders.count(Hook::Run), 2);
    Ok(())
}

async fn each_end_of_run<C: Component>() -> Result<()> {
    let (mut lone, script) = lone::<C>(none()).await?;
    script.fail_next(Hook::Run, Error::retryable("the socket closed"));
    assert_eq!(text(lone.run().await), "the socket closed");
    lone.start().await?;
    script.panic_next(Hook::Run);
    let panicked = AssertUnwindSafe(lone.run()).catch_unwind();
    assert!(panicked.await.is_err());
    lone.start().await?;

    // A `run` that has begun ends when the test says so.
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());
    script.end_run();
    run.await?;

    // After the graph dropped a `run`, the script is for the next one.
    assert!(lone.run().now_or_never().is_none());
    script.fail_next(Hook::Run, Error::permanent("never"));
    assert_eq!(text(lone.run().await), "never");
    assert_eq!(script.count(Hook::Run), 5);
    Ok(())
}

#[tokio::test]
async fn run_of_a_source_ends_as_the_script_says() -> Result<()> {
    each_end_of_run::<ScriptedSource>().await
}

#[tokio::test]
async fn run_of_a_continuous_model_and_of_a_reaction_ends_as_the_script_says() -> Result<()> {
    each_end_of_run::<ScriptedModel>().await?;
    each_end_of_run::<ScriptedReaction>().await
}

#[tokio::test]
async fn g6_an_object_that_is_built_and_does_not_run_takes_no_push() -> Result<()> {
    let scripts = Scripts::new();
    let mut active = LoneComponent::named::<ScriptedSource>(scripts.instance(), "a", none())?;
    active.start().await?;
    let mut run = pin!(active.run());
    assert!(poll!(run.as_mut()).is_pending());
    let staged = LoneComponent::named::<ScriptedSource>(scripts.instance(), "a", none())?;
    scripts.script("a").push("out", order("1", 10)).await?;
    assert_eq!(active.side().sent("out"), [order("1", 10)]);
    assert_eq!(staged.side().calls(), []);
    Ok(())
}

#[tokio::test]
async fn a_line_for_run_is_for_the_next_one_while_run_waits_at_a_gate() -> Result<()> {
    let (lone, script) = lone::<ScriptedSource>(none()).await?;
    let gate = script.hold(Hook::Run);
    let mut run = pin!(lone.run());
    assert!(poll!(run.as_mut()).is_pending());
    let the_next_one = Outcome::Fail(Error::permanent("the next one"));
    assert_eq!(script.next_numbered(Hook::Run, the_next_one), 2);
    gate.release();
    run.await?;
    assert_eq!(text(lone.run().await), "the next one");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_script_does_not_hold_an_object_that_is_gone() -> Result<()> {
    let scripts = Scripts::new();
    let mut lone = LoneComponent::named::<ScriptedSource>(scripts.instance(), "a", none())?;
    lone.start().await?;
    assert!(lone.run().now_or_never().is_none());
    scripts.script("a").outputs().await?;
    drop(lone);
    assert!(scripts.script("a").outputs().await.is_err());
    Ok(())
}
