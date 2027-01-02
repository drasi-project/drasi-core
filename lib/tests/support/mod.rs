// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared fixtures of DrasiLib's integration test programs. Each program
//! includes this module once as `crate::support`.

#![allow(dead_code)]

pub mod definition;
pub mod flowing;
pub mod graph_fixtures;
pub mod kept_store;
pub mod marked_store;
pub mod metrics;
pub mod query;
pub mod scripted_instance;

use drasi_lib::{
    config::{ComponentId, ComponentName},
    definition::GraphDefinition,
    graph::ComponentHandle,
    DrasiLib,
};
use std::sync::atomic::{AtomicU64, Ordering};

/// The graph of an instance, for a test of the graph itself.
pub trait HostAccess {
    /// The control of the graph.
    fn graph_control(&self) -> drasi_lib::Result<drasi_lib::graph::GraphControl>;
    /// One pass of the reconciliation that the graph makes by itself, with its answer.
    fn reconcile(
        &self,
    ) -> impl std::future::Future<Output = drasi_lib::Result<drasi_lib::management::ManagementStatus>>
           + Send;
}

impl HostAccess for DrasiLib {
    fn graph_control(&self) -> drasi_lib::Result<drasi_lib::graph::GraphControl> {
        drasi_lib::test_support::graph_control(self)
    }
    async fn reconcile(&self) -> drasi_lib::Result<drasi_lib::management::ManagementStatus> {
        drasi_lib::test_support::reconcile(self).await
    }
}

/// A builder of an instance that takes component IDs and objects from the test.
pub trait ExternalIds {
    fn with_external_component_ids(self) -> Self;
}

impl ExternalIds for drasi_lib::DrasiLibBuilder {
    fn with_external_component_ids(self) -> Self {
        drasi_lib::test_support::with_external_component_ids(self)
    }
}

/// The kinds of the scripted components of `drasi-scripted-components`.
pub const SOURCE: &str = "test.source/scripted";
pub const MODEL: &str = "test.continuous-model/scripted";
pub const REACTION: &str = "test.reaction/scripted";

/// The libtest name of test function `name` declared in the module whose
/// `module_path!()` is `module_path`, for tests that run one test of their own
/// program in a child process (`--exact`).
pub fn test_name(module_path: &str, name: &str) -> String {
    match module_path.split_once("::") {
        Some((_, module)) => format!("{module}::{name}"),
        None => name.to_owned(),
    }
}

/// Stable fixture UUID selected independently of the component's name.
pub fn component_id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

/// Allocate an independent name for cases that do not exercise name selection.
pub fn component_name() -> ComponentName {
    static NEXT_NAME: AtomicU64 = AtomicU64::new(1);
    ComponentName::try_new(format!(
        "fixture-{}",
        NEXT_NAME.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("valid fixture component name")
}

/// Replaces the instance's whole desired state with `desired` through the
/// kept graph-level interface: the operations that change the configuration
/// at `expected_revision` into `desired`
/// ([`drasi_lib::management::diff`]), applied with
/// [`DrasiLib::apply_operations`].
pub async fn apply_desired(
    core: &DrasiLib,
    expected_revision: u64,
    request_id: impl Into<String>,
    desired: drasi_lib::management::DesiredInstance,
) -> drasi_lib::Result<drasi_lib::management::AcceptanceReceipt> {
    let current = core.configuration()?;
    let operations = drasi_lib::management::diff(&current.desired, &desired)?;
    core.apply_operations(
        expected_revision,
        request_id,
        &operations,
        Vec::new(),
        Default::default(),
    )
    .await
}

/// The ID of the component `name` in the accepted configuration, which an
/// accepted request has before the graph publishes it.
pub fn declared_id(core: &DrasiLib, name: &str) -> anyhow::Result<ComponentId> {
    core.configuration()?
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .ok_or_else(|| anyhow::anyhow!("nothing is declared as {name}"))
}

/// A partial definition with one entry: `entry`, named `name`, in `section`.
pub fn one_entry(
    section: drasi_lib::definition::RoleSection,
    name: &str,
    entry: drasi_lib::definition::ComponentEntry,
) -> GraphDefinition {
    let mut definition = GraphDefinition::new();
    definition
        .section_mut(section)
        .insert(name.to_owned(), entry);
    definition
}

/// The handle of the component `name`, once the graph has settled the
/// accepted revision `revision`.
pub async fn settled_handle(
    core: &DrasiLib,
    revision: u64,
    name: &str,
) -> anyhow::Result<ComponentHandle> {
    tokio::time::timeout(std::time::Duration::from_secs(30), core.settled(revision)).await??;
    Ok(core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?)
}

/// Removes the component `name` (`remove_component`, the request
/// `Request::removal(name)`), and waits until the graph has carried the
/// removal out: the component is gone with everything it held.
pub async fn remove(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    let outcome = core.remove_component(name).await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        core.settled(outcome.revision),
    )
    .await??;
    Ok(())
}

/// Waits on the instance's status stream until the component `name` is in
/// one of the states `expected`, and returns that state. Fails after
/// `deadline`, naming the last state seen.
pub async fn wait_state(
    core: &DrasiLib,
    name: &str,
    expected: &[drasi_lib::graph::LifecycleState],
    deadline: std::time::Duration,
) -> anyhow::Result<drasi_lib::graph::LifecycleState> {
    use futures::StreamExt as _;
    let mut updates = Box::pin(core.watch());
    let mut last = None;
    let waited = tokio::time::timeout(deadline, async {
        loop {
            if let Ok(component) = core.component(name).await {
                if expected.contains(&component.state) {
                    return Ok(component.state);
                }
                last = Some(component.state);
            }
            if updates.next().await.is_none() {
                anyhow::bail!("the instance stopped reporting its status");
            }
        }
    })
    .await;
    match waited {
        Ok(state) => state,
        Err(_) => anyhow::bail!("{name} did not reach {expected:?}; last {last:?}"),
    }
}

/// A component's state and message through DrasiLib's public inspection,
/// whatever its role: the cause of its failure, else what it waits for;
/// `None` when the instance has no component of that name.
pub async fn status(
    core: &DrasiLib,
    name: &str,
) -> Option<(drasi_lib::graph::LifecycleState, Option<String>)> {
    let info = core.component(name).await.ok()?;
    let message = info.failure.map(|failure| failure.cause).or_else(|| {
        (!info.waiting_for.is_empty()).then(|| {
            format!(
                "Waiting for {}",
                info.waiting_for
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
    });
    Some((info.state, message))
}

/// Waits until the component `name` is in the state `expected`, and
/// returns its message.
pub async fn wait_status(
    core: &DrasiLib,
    name: &str,
    expected: drasi_lib::graph::LifecycleState,
) -> Option<String> {
    let mut last = None;
    let waited = tokio::time::timeout(drasi_scripted_components::WAIT, async {
        loop {
            let now = status(core, name).await;
            if let Some((status, message)) = &now {
                if *status == expected {
                    return message.clone();
                }
            }
            last = now;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    match waited {
        Ok(message) => message,
        Err(_) => panic!("{name} did not reach {expected:?}; last {last:?}"),
    }
}
