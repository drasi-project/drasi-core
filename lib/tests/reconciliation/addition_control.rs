// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![cfg(test)]

use crate::support as fixture_support;
use fixture_support::scripted_instance::{called, entered, settle, started, state, DEFINITION};
use fixture_support::{wait_status, SOURCE};

use drasi_contracts::contract::{Change, Error, Node};
use drasi_lib::graph::*;
use drasi_lib::{DrasiError, DrasiLib, Entry};
use drasi_scripted_components::{Gate, Hook, Script, Scripts};
use std::time::Duration;

const EMPTY: &str = "version: 1";

/// Only a fault of the request refuses it. What the new component does afterwards is in its
/// state, and changes nothing for the others.
#[tokio::test]
async fn addition_reports_only_graph_rejection_and_waits_report_node_failures() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = started(&scripts, EMPTY).await?;
    // The object of `invalid` cannot be built, and the request is accepted.
    scripts
        .script("invalid")
        .fail_next(Hook::Build, Error::permanent("not a source"));
    core.add_source("invalid", Entry::kind(SOURCE)).await?;
    wait_status(&core, "invalid", LifecycleState::CreationFailed).await;
    let failure = core.component("invalid").await?.failure;
    assert_eq!(
        failure.map(|failure| failure.phase),
        Some(FailurePhase::Creation)
    );
    assert!(matches!(
        core.add_source("invalid", Entry::kind(SOURCE)).await,
        Err(DrasiError::NameTaken { .. })
    ));
    assert!(core.component_entry("invalid").is_ok());

    scripts
        .script("failing")
        .fail_next(Hook::Start, Error::permanent("injected startup failure"));
    core.add_source("failing", Entry::kind(SOURCE)).await?;
    wait_status(&core, "failing", LifecycleState::Failed).await;
    let failure = core.component("failing").await?.failure;
    assert_eq!(
        failure.map(|failure| failure.phase),
        Some(FailurePhase::Activation)
    );

    core.add_source("healthy", Entry::kind(SOURCE)).await?;
    wait_status(&core, "healthy", LifecycleState::Running).await;
    core.stop_component("healthy").await?;
    core.start_component("healthy").await?;
    assert_eq!(scripts.script("healthy").objects().len(), 1);
    core.shutdown().await.result?;
    Ok(())
}

/// `initialize` of `pending` does not return. Another component is added and starts
/// meanwhile.
async fn pending_construction(scripts: &Scripts) -> anyhow::Result<(DrasiLib, Script, Gate)> {
    let pending = scripts.script("pending");
    let gate = pending.hold(Hook::Initialize);
    let core = started(scripts, EMPTY).await?;
    core.add_source("pending", Entry::kind(SOURCE)).await?;
    entered(&gate).await?;
    tokio::time::timeout(Duration::from_secs(2), async {
        core.add_source("unrelated", Entry::kind(SOURCE)).await?;
        wait_status(&core, "unrelated", LifecycleState::Running).await;
        anyhow::Ok(())
    })
    .await
    .expect("another component waited for `pending`")?;
    assert_eq!(state(&core, "pending").await?, LifecycleState::Creating);
    Ok((core, pending, gate))
}

#[tokio::test]
async fn pending_construction_does_not_block_additions() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, pending, gate) = pending_construction(&scripts).await?;
    gate.release();
    wait_status(&core, "pending", LifecycleState::Running).await;
    assert_eq!(pending.objects().len(), 1);
    core.shutdown().await.result?;
    Ok(())
}

/// A stop request there calls no hook, and says that the component is not to run (P9).
#[tokio::test]
async fn pending_construction_does_not_block_additions_and_can_be_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, pending, gate) = pending_construction(&scripts).await?;
    tokio::time::timeout(Duration::from_secs(2), core.stop_component("pending"))
        .await
        .expect("the stop waited for `pending`")?;
    gate.release();
    settle(&core).await?;
    core.remove_component("unrelated").await?;
    settle(&core).await?;
    assert_eq!(pending.count(Hook::Start), 0);
    let info = core.component("pending").await?;
    assert_eq!(info.state, LifecycleState::Stopped);
    assert!(info.failure.is_none());
    core.shutdown().await.result?;
    Ok(())
}

/// `orders` is removed and comes again. What the first object was given to push with is
/// refused, and changes nothing at the second one.
#[tokio::test]
async fn removing_and_readding_an_id_invalidates_old_component_and_control_handles(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    let core = started(&scripts, DEFINITION).await?;
    let old = orders.outputs().await.map_err(anyhow::Error::msg)?;
    let order = || Change::insert(Node::new("Order", "1"));
    old.push("out", order()).await.map_err(anyhow::Error::msg)?;
    core.stop_component("orders").await?;
    core.remove_component("orders").await?;
    settle(&core).await?;
    assert!(matches!(
        core.start_component("orders").await,
        Err(DrasiError::NotFound { .. })
    ));
    let gone = scripts.script("orders").objects();

    core.add_source("orders", Entry::kind(SOURCE)).await?;
    settle(&core).await?;
    wait_status(&core, "orders", LifecycleState::Running).await;
    called(&orders, Hook::Run, 2).await?;
    assert_ne!(orders.objects().last(), gone.last());
    assert!(old.push("out", order()).await.is_err());
    let new = orders.outputs().await.map_err(anyhow::Error::msg)?;
    new.push("out", order()).await.map_err(anyhow::Error::msg)?;
    assert_eq!(state(&core, "orders").await?, LifecycleState::Running);
    core.shutdown().await.result?;
    Ok(())
}

/// `orders` and `email` are not to run. They are connected, and that starts none of them.
#[tokio::test]
async fn connecting_deferred_components_does_not_start_them_before_explicit_activation(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let deferred = "
version: 1
sources:
  orders: { kind: test.source/scripted, autoStart: false }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, autoStart: false }
";
    let core = started(&scripts, deferred).await?;
    let update = core.update_component("email", |entry| entry.input("orders"));
    update.await?;
    settle(&core).await?;
    let (orders, email) = (
        core.component("orders").await?,
        core.component("email").await?,
    );
    assert_eq!(email.dependencies, [orders.id]);
    for name in ["orders", "email"] {
        assert_eq!(state(&core, name).await?, LifecycleState::Stopped, "{name}");
        assert_eq!(scripts.script(name).count(Hook::Start), 0, "{name}");
    }
    for name in ["orders", "email"] {
        core.start_component(name).await?;
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
    }
    core.shutdown().await.result?;
    Ok(())
}
