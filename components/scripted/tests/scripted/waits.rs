// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Waits end with the call that they wait for, or say what they waited for.

use drasi_contracts::contract::{prelude::*, testing::LoneComponent};
use drasi_scripted_components::*;
use tokio::{join, time::Instant};

use crate::{lone, none, order, text};

#[tokio::test(start_paused = true)]
async fn a_wait_ends_when_the_call_comes() -> Result<()> {
    let scripts = Scripts::new();
    let mut lone = LoneComponent::named::<ScriptedReaction>(scripts.instance(), "a", none())?;
    let script = scripts.script("a");
    let begun = Instant::now();
    let graph = async {
        sleep(Duration::from_secs(1)).await;
        lone.start().await?;
        lone.step("in", order("1", 10)).await
    };
    let (graph, started, stepped, any) = join!(
        graph,
        script.wait_count(Hook::Start, 1),
        script.wait_records(1),
        scripts.wait_for("a step", |calls| calls
            .iter()
            .any(|call| call.hook == Hook::Step)),
    );
    graph.and(started).and(stepped).and(any)?;
    assert_eq!(begun.elapsed().as_secs(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_wait_has_a_limit_and_says_what_it_waited_for() -> Result<()> {
    let (_lone, script) = lone::<ScriptedSource>(none()).await?;
    let begun = Instant::now();
    let error = text(script.wait_count(Hook::Start, 2).await);
    assert_eq!(begun.elapsed(), WAIT);
    assert_eq!(
        error,
        "waited 20s for 2 calls of Start of `a`; the calls:\n  a#1 Build ok\n  \
         a#1 Initialize ok\n  a#1 Start ok"
    );
    let gate = script.hold(Hook::Stop);
    let error = text(gate.entered().await);
    assert_eq!(error, "waited 20s for Stop of `a` to reach its gate");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_wait_for_records_leaves_out_a_step_that_failed() -> Result<()> {
    let (mut lone, script) = lone::<ScriptedReaction>(none()).await?;
    script.fail_step(1, Error::retryable("no"));
    assert!(lone.step("in", order("1", 10)).await.is_err());
    assert!(script.wait_records(1).await.is_err());
    lone.start().await?;
    lone.step("in", order("1", 10)).await?;
    script.wait_records(1).await
}
