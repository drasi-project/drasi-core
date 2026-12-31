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

use crate::support::scripted_instance::{
    builder, hooks, settle, started, starts_without, DEFINITION,
};
use crate::support::wait_status;

use drasi_contracts::contract::{Change, Error, Node};
use drasi_lib::graph::*;
use drasi_lib::{status::Fix, DrasiError};
use drasi_scripted_components::{Hook, Scripts};
use std::time::Duration;

macro_rules! both_tokio_flavors {
    ($name:ident, $scenario:ident) => {
        mod $name {
            #[tokio::test(flavor = "current_thread")]
            async fn current_thread() -> anyhow::Result<()> {
                tokio::time::timeout(super::Duration::from_secs(15), super::$scenario())
                    .await
                    .expect("reconciliation deadlocked")
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn multi_thread() -> anyhow::Result<()> {
                tokio::time::timeout(super::Duration::from_secs(15), super::$scenario())
                    .await
                    .expect("reconciliation deadlocked")
            }
        }
    };
}

/// After a failed creation neither a start nor a stop request is valid
/// (`spec/component_state.qnt`): each is refused, the failure stays on record
/// and nothing is built. The request there is a retry.
#[tokio::test]
async fn start_and_stop_requests_are_refused_after_a_failed_creation() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(
        Hook::Build,
        Error::permanent("invalid runtime configuration"),
    );
    let core = builder(&scripts, DEFINITION).build().await?;
    starts_without(&core, &["email"]).await;
    wait_status(&core, "email", LifecycleState::CreationFailed).await;
    let before = hooks(&email);
    for request in ["stop", "start"] {
        let result = if request == "stop" {
            core.stop_component("email").await
        } else {
            core.start_component("email").await.map(drop)
        };
        assert!(
            matches!(
                &result,
                Err(DrasiError::RequestRefused {
                    component,
                    state: LifecycleState::CreationFailed,
                    fix: Fix::Retry,
                }) if component == "email"
            ),
            "{request}: {result:?}"
        );
        let info = core.component("email").await?;
        assert_eq!(info.state, LifecycleState::CreationFailed, "{request}");
        assert!(
            info.failure.is_some(),
            "the failure stays on record after a refused {request}"
        );
    }
    assert_eq!(hooks(&email), before, "a refused request builds nothing");
    // The request there is a retry.
    core.retry_component("email").await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    assert!(core.component("email").await?.failure.is_none());
    assert_eq!(email.count(Hook::Build), 2);
    core.shutdown().await.result?;
    Ok(())
}

/// `email` has no input at first, and is built. With its first input it gets a new object,
/// as a component whose inputs change does.
async fn component_starts_with_empty_inputs_then_acquires_its_binding() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let unconnected = "
version: 1
sources:
  orders: { kind: test.source/scripted }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none }
";
    let core = started(&scripts, unconnected).await?;
    let info = core.component("email").await?;
    assert!(info.failure.is_none());
    assert!(info.waiting_for.is_empty());
    assert!(info.dependencies.is_empty());
    assert_eq!(email.objects().len(), 1);

    let update = core.update_component("email", |entry| entry.input("orders"));
    update.await?;
    settle(&core).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    let orders = core.component("orders").await?;
    assert_eq!(core.component("email").await?.dependencies, [orders.id]);
    assert_eq!(email.objects().len(), 2);
    let order = Change::insert(Node::new("Order", "1"));
    let pushed = scripts.script("orders").push("out", order).await;
    pushed.map_err(anyhow::Error::msg)?;
    email.wait_records(1).await.map_err(anyhow::Error::msg)?;
    core.shutdown().await.result?;
    Ok(())
}

both_tokio_flavors!(
    component_missing_input,
    component_starts_with_empty_inputs_then_acquires_its_binding
);
