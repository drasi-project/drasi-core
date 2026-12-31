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

use crate::error::OperationSubject;
use crate::{ComponentId, DrasiError, DrasiLib, Result};

impl DrasiLib {
    /// Returns a handle to the component with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`] if the instance is not initialized,
    /// or an [`OperationFailed`](DrasiError::OperationFailed) error if no
    /// component has this UUID.
    pub(crate) fn component_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .control()
            .and_then(|control| Ok(control.component_handle_by_id(id)?))
            .and_then(|handle| self.graph_runtime.public_handle(handle))
            .map_err(|error| {
                DrasiError::operation_failed(
                    "component",
                    OperationSubject::Id(id.clone()),
                    "get",
                    error.to_string(),
                )
                .with_cause(error)
            })
    }

    /// The control of the instance's graph, for this crate and its tests.
    pub(crate) fn graph_control(&self) -> Result<crate::graph::GraphControl> {
        self.state_guard.require_initialized()?;
        Ok(self.graph_runtime.public_control()?)
    }

    pub(crate) async fn start_parallel_components(&self) -> anyhow::Result<()> {
        let runtime = &self.graph_runtime;
        let mut failures = Vec::new();
        if let Err(error) = runtime
            .start_graph_components(self.management.get().is_some())
            .await
        {
            failures.push(error.context("components"));
        }
        if self.is_shutdown.load(std::sync::atomic::Ordering::Acquire) {
            failures.push(
                anyhow::Error::new(crate::graph::GraphError::Cancelled)
                    .context("instance shutdown interrupted startup"),
            );
        }
        if !failures.is_empty() {
            return Err(crate::error::OperationFailures::new(
                "instance startup had failures",
                failures,
            )
            .into());
        }
        Ok(())
    }
    /// Subscribes to the captured logs of the component with this UUID.
    ///
    /// Returns the retained log history (oldest first) and a broadcast
    /// receiver for later messages. Pass the component's role; a Continuous
    /// Query is a [`crate::graph::ComponentRole::ContinuousModel`].
    ///
    /// # Errors
    ///
    /// Returns an error if no component has this UUID, or
    /// [`DrasiError::InvalidConfig`] if the role is not the component's.
    pub(crate) async fn subscribe_component_logs_by_id(
        &self,
        role: crate::graph::ComponentRole,
        component_id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.component_by_id(component_id)?;
        let publication = self.graph_control()?.registry_snapshot();
        let key = self
            .graph_runtime
            .component_log_key(&publication, component_id)?;
        if role != key.role {
            return Err(DrasiError::invalid_config(format!(
                "component '{component_id}' is a '{}', not a '{}'",
                key.role.as_str(),
                role.as_str()
            )));
        }
        Ok(self.log_registry.subscribe_by_key(&key).await)
    }
}
