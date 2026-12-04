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

use super::ComponentGraphView;
use crate::component_events::ComponentStatus;

/// Waits until the component with this UUID reaches one of `target_statuses`,
/// and returns that status.
///
/// It waits on the graph's registry publications, without polling.
///
/// # Errors
///
/// Returns [`crate::DrasiError::ComponentNotFound`] if no component has this
/// UUID (also when it is removed while waiting), and
/// [`crate::DrasiError::InvalidState`] if `timeout` expires, the instance was
/// dropped or the publication stream closed.
pub async fn wait_for_status_by_id(
    graph: &ComponentGraphView,
    component_id: &crate::ComponentId,
    target_statuses: &[ComponentStatus],
    timeout: std::time::Duration,
) -> crate::error::Result<ComponentStatus> {
    let mut changes = graph.inspector()?.subscribe();
    tokio::time::timeout(timeout, async {
        loop {
            changes.borrow_and_update();
            let snapshot = graph.snapshot().await?;
            let component = snapshot.get_component_by_id(component_id).ok_or_else(|| {
                crate::DrasiError::component_not_found_by_id("component", component_id)
            })?;
            if target_statuses.contains(&component.status) {
                return Ok(component.status);
            }
            changes.changed().await.map_err(|_| {
                crate::DrasiError::invalid_state("the graph publication stream closed")
            })?;
        }
    })
    .await
    .map_err(|elapsed| {
        crate::DrasiError::invalid_state(format!(
            "Timed out waiting for component '{component_id}' to reach {target_statuses:?}"
        ))
        .with_cause(elapsed)
    })?
}

/// Waits until the component with this name reaches one of `target_statuses`,
/// and returns that status.
///
/// The name is resolved once, before waiting.
///
/// # Errors
///
/// Returns [`crate::DrasiError::ComponentNotFound`] if no component has this
/// name, and otherwise the errors of [`wait_for_status_by_id`].
pub async fn wait_for_status_by_name(
    graph: &ComponentGraphView,
    name: &crate::ComponentName,
    target_statuses: &[ComponentStatus],
    timeout: std::time::Duration,
) -> crate::error::Result<ComponentStatus> {
    let snapshot = graph.snapshot().await?;
    let id = snapshot
        .get_component_by_name(name)
        .and_then(|node| node.id.component_id())
        .ok_or_else(|| crate::DrasiError::component_not_found_by_name("component", name))?;
    wait_for_status_by_id(graph, id, target_statuses, timeout).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{test_fixtures::creation::BuilderFixtures, DrasiLib};
    use std::time::Duration;

    async fn instance() -> DrasiLib {
        DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_graph_source("source-1")
            .build()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn test_wait_for_status_already_reached() {
        let core = instance().await;
        let source = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("source-1")
                    .expect("fixture component name"),
            )
            .unwrap();
        let status = wait_for_status_by_id(
            &core.component_graph(),
            source.id(),
            &[ComponentStatus::Added],
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        assert_eq!(status, ComponentStatus::Added);
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_wait_for_status_component_not_found() {
        let core = instance().await;
        let missing = crate::config::ComponentId::generate();
        let error = wait_for_status_by_id(
            &core.component_graph(),
            &missing,
            &[ComponentStatus::Running],
            Duration::from_millis(100),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("not found"));
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_wait_for_status_timeout() {
        let core = instance().await;
        let source = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("source-1")
                    .expect("fixture component name"),
            )
            .unwrap();
        let error = wait_for_status_by_id(
            &core.component_graph(),
            source.id(),
            &[ComponentStatus::Running],
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Timed out"));
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_wait_for_status_reaches_target_via_update() {
        let core = instance().await;
        let source = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("source-1")
                    .expect("fixture component name"),
            )
            .unwrap();
        let graph = core.component_graph();
        let waiter = wait_for_status_by_id(
            &graph,
            source.id(),
            &[ComponentStatus::Running],
            Duration::from_secs(2),
        );
        tokio::pin!(waiter);
        assert!(futures::poll!(&mut waiter).is_pending());
        core.start_source_by_id(source.id()).await.unwrap();
        assert_eq!(waiter.await.unwrap(), ComponentStatus::Running);
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn test_wait_for_status_multiple_targets() {
        let core = instance().await;
        let source = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("source-1")
                    .expect("fixture component name"),
            )
            .unwrap();
        let status = wait_for_status_by_id(
            &core.component_graph(),
            source.id(),
            &[ComponentStatus::Running, ComponentStatus::Added],
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        assert_eq!(status, ComponentStatus::Added);
        core.shutdown().await.unwrap();
    }
}
