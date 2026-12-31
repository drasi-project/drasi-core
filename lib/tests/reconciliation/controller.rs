// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![cfg(test)]

use crate::support as fixture_support;
use fixture_support::scripted_instance::{
    builder, entered, hooks, in_time, settle, started, state, yaml, DEFINITION,
};
use fixture_support::wait_status;

use anyhow::Context as _;
use drasi_contracts::contract::Error;
use drasi_lib::graph::*;
use drasi_lib::{DrasiError, DrasiLib};
use drasi_scripted_components::{Hook, Scripts};
use futures::StreamExt as _;

// ---------------------------------------------------------------------
// The states of a component, through the public API of DrasiLib.
// ---------------------------------------------------------------------

/// A stop request withdraws a start that waits (`spec/component_state.qnt`,
/// `requestStopBlocked`): no hook runs, and the component is Stopped and waits for nothing
/// when its producer comes.
#[tokio::test]
async fn a_stop_request_withdraws_a_start_that_waits() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let (without_model, reactions) = DEFINITION.split_once("reactions:").expect("an entry");
    let (source, _) = without_model
        .split_once("continuousModels:")
        .expect("an entry");
    let core = started(&scripts, &format!("{source}reactions:{reactions}")).await?;
    let info = core.component("email").await?;
    assert_eq!(info.state, LifecycleState::Blocked);
    assert!(!info.waiting_for.is_empty());
    core.stop_component("email").await?;

    core.apply(yaml(DEFINITION)?).await?;
    settle(&core).await?;
    let info = core.component("email").await?;
    assert_eq!(info.state, LifecycleState::Stopped);
    assert!(info.waiting_for.is_empty(), "{:?}", info.waiting_for);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(hooks(&email), [Hook::Build, Hook::Initialize]);
    core.shutdown().await.result?;
    assert_eq!(email.count(Hook::Stop), 0);
    Ok(())
}

/// The hooks of a component that ran and is gone.
const ENDED: [Hook; 5] = [Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop, Hook::Dispose];

/// `spec/component_state.qnt`: the graph stops a started component, then
/// disposes it. The component is Disposing while its `dispose` hook runs,
/// and its node is deleted only from that state.
#[tokio::test]
async fn a_removed_component_is_stopped_then_disposed_then_deleted() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let core = started(&scripts, DEFINITION).await?;
    let gate = email.hold(Hook::Dispose);
    core.remove_component("email").await?;
    entered(&gate).await?;
    assert_eq!(hooks(&email), ENDED);
    assert_eq!(state(&core, "email").await?, LifecycleState::Disposing);
    gate.release();
    settle(&core).await?;
    assert!(matches!(
        core.component("email").await,
        Err(DrasiError::NotFound { .. })
    ));
    core.shutdown().await.result?;
    Ok(())
}

/// A shutdown stops and disposes each object once, and nothing is left to dispose
/// afterwards. (A host cannot read a state during a shutdown or after it: the state is
/// Disposing here as in `a_removed_component_is_stopped_then_disposed_then_deleted`.)
#[tokio::test]
async fn a_cancelled_run_disposes_from_disposing_and_leaves_the_node_pending() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let core = started(&scripts, DEFINITION).await?;
    let gate = email.hold(Hook::Dispose);
    let (ended, look) = tokio::join!(core.shutdown(), async {
        entered(&gate).await?;
        assert_eq!(hooks(&email), ENDED);
        gate.release();
        anyhow::Ok(())
    });
    look?;
    ended.result?;
    core.shutdown().await.result?;
    assert_eq!(hooks(&email), ENDED);
    Ok(())
}

/// A `dispose` that fails leaves the component in Disposing with its
/// failure: the object is not gone, so the node is neither deleted nor
/// Pending. The graph calls `dispose` again from that state.
async fn a_failed_dispose(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let email = scripts.script("email");
    email.fail_next(
        Hook::Dispose,
        Error::permanent("the destination cannot be cleaned up"),
    );
    let core = started(scripts, DEFINITION).await?;
    let mut updates = Box::pin(core.watch());
    core.remove_component("email").await?;
    let failed = in_time("the clean-up", async {
        loop {
            let info = core.component("email").await?;
            if info.failure.is_some() {
                return anyhow::Ok(info);
            }
            updates.next().await.context("the instance ended")?;
        }
    })
    .await?;
    assert_eq!(failed.state, LifecycleState::Disposing);
    let failure = failed.failure.expect("a failure");
    assert!(
        failure.cause.contains("cannot be cleaned up"),
        "{failure:?}"
    );
    assert_eq!(hooks(&email), ENDED);
    Ok(core)
}

#[tokio::test]
async fn a_failed_dispose_stays_in_disposing() -> anyhow::Result<()> {
    a_failed_dispose(&Scripts::new()).await.map(drop)
}

/// The shutdown disposes what is left.
#[tokio::test]
async fn a_failed_dispose_stays_in_disposing_and_is_tried_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = a_failed_dispose(&scripts).await?;
    core.shutdown().await.result?;
    let email = scripts.script("email");
    assert_eq!(hooks(&email), [&ENDED[..], &[Hook::Dispose]].concat());
    Ok(())
}

/// `spec/component_state.qnt`: a failure goes through Stopping. The graph
/// calls `stop` on the component that failed, shows the failure meanwhile,
/// and publishes Failed when the hook has returned. A later stop request or
/// shutdown does not call `stop` again.
#[tokio::test]
async fn a_start_that_fails_is_stopped_before_it_is_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    for _ in 0..10 {
        orders.fail_next(
            Hook::Start,
            Error::permanent("the upstream refuses the connection"),
        );
    }
    let gate = orders.hold(Hook::Stop);
    let core = builder(&scripts, DEFINITION).build().await?;
    let stopped = [Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop];
    let look = async {
        entered(&gate).await?;
        assert_eq!(hooks(&orders), stopped);
        let info = core.component("orders").await?;
        assert_eq!(info.state, LifecycleState::Stopping);
        assert!(info.failure.is_some());
        gate.release();
        anyhow::Ok(())
    };
    let (start, look) = tokio::join!(core.start(), look);
    look?;
    assert!(start.is_err());
    wait_status(&core, "orders", LifecycleState::Failed).await;
    assert!(core.component("orders").await?.failure.is_some());

    // Nothing is left to stop: the request acknowledges the failure.
    core.stop_component("orders").await?;
    let info = core.component("orders").await?;
    assert_eq!(info.state, LifecycleState::Stopped);
    assert!(info.failure.is_none());
    assert_eq!(hooks(&orders), stopped);
    core.shutdown().await.result?;
    assert_eq!(hooks(&orders), ENDED);
    Ok(())
}

/// The `stop` of a start that failed ran when it failed. A retry calls no
/// second `stop`: it starts the same object again.
#[tokio::test]
async fn a_retry_starts_a_failed_component_again_without_a_second_stop() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    orders.fail_next(
        Hook::Start,
        Error::permanent("the upstream refuses the connection"),
    );
    let core = builder(&scripts, DEFINITION).build().await?;
    assert!(core.start().await.is_err());
    wait_status(&core, "orders", LifecycleState::Failed).await;
    let mut expected = vec![Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop];
    assert_eq!(hooks(&orders), expected);

    core.retry_component("orders").await?;
    wait_status(&core, "orders", LifecycleState::Running).await;
    assert!(core.component("orders").await?.failure.is_none());
    expected.push(Hook::Start);
    assert_eq!(hooks(&orders), expected);
    core.shutdown().await.result?;
    expected.extend([Hook::Stop, Hook::Dispose]);
    assert_eq!(hooks(&orders), expected);
    assert_eq!(orders.objects().len(), 1);
    Ok(())
}

/// A stop of `orders` while its `start` does not return: the graph ends the start, and the
/// readers of `orders` go on.
#[tokio::test(flavor = "current_thread")]
async fn a_live_stop_command_cancels_pending_start_without_waiting_for_its_component_lock(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (orders, model) = (scripts.script("orders"), scripts.script("big-orders"));
    let gate = orders.hold(Hook::Start);
    let core = builder(&scripts, DEFINITION).build().await?;
    let (started, stopped) = in_time("the stop", async {
        tokio::join!(core.start(), async {
            entered(&gate).await?;
            core.stop_component("orders").await?;
            anyhow::Ok(())
        })
    })
    .await;
    assert!(started.is_err(), "the start of `orders` did not end");
    stopped?;
    assert_eq!(state(&core, "orders").await?, LifecycleState::Stopped);
    assert_eq!(orders.count(Hook::Stop), 1);
    assert_eq!(model.count(Hook::Stop), 0);
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    assert!(core.component("big-orders").await?.waiting_for.is_empty());
    core.shutdown().await.result?;
    assert_eq!(orders.count(Hook::Stop), 1);
    assert_eq!(model.count(Hook::Stop), 1);
    Ok(())
}
