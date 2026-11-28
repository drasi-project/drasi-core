// Copyright 2025 The Drasi Authors.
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

//! Source management operations for DrasiLib
//!
//! This module provides source operations: removing, starting, stopping and
//! inspecting graph sources. Sources are added as graph components.
//! `ComponentName` selectors are exact current source names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

use futures::stream::Stream;

use crate::channels::{ComponentEvent, ComponentStatus};
use crate::component_ops::map_component_error;
use crate::config::{ComponentId, SourceRuntime};
use crate::error::Result;
use crate::lib_core::DrasiLib;
use crate::schema::{GraphSchema, SourceSchema};
use crate::ComponentName;

impl DrasiLib {
    /// Remove a source from a running server
    ///
    /// If the source is running, it will be stopped first before removal.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.remove_source_by_name(&drasi_lib::ComponentName::try_new("old-source")?, false).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn remove_source_by_name(&self, name: &ComponentName, cleanup: bool) -> Result<()> {
        let id = self.resolve_component_name(name, "source")?;
        self.remove_source_by_id(&id, cleanup).await
    }

    /// Remove the source with the supplied immutable UUID.
    pub async fn remove_source_by_id(&self, id: &ComponentId, cleanup: bool) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.computation_runtime
                .remove_component(id, "source", cleanup)
                .await,
            "source",
            id,
            "remove",
        )
    }

    /// Start a stopped source
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.start_source_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn start_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "source")?;
        self.start_source_by_id(&id).await
    }

    /// Start the source with the supplied immutable UUID.
    ///
    /// Use a `ComponentId` obtained from an admission handle or
    /// [`Self::component_by_name`]; UUID-shaped names passed to [`Self::start_source_by_name`]
    /// is always interpreted as a source name.
    pub async fn start_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.computation_runtime.start_component(id, "source").await,
            "source",
            id,
            "start",
        )
    }

    /// Stop a running, starting, or failed source.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.stop_source_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn stop_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "source")?;
        self.stop_source_by_id(&id).await
    }

    /// Stop the source with the supplied immutable UUID.
    pub async fn stop_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.computation_runtime.stop_component(id, "source").await,
            "source",
            id,
            "stop",
        )
    }

    /// List all sources with their current status
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let sources = core.list_sources().await?;
    /// for component in sources {
    ///     println!("Source {}: {:?}", component.id, component.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn list_sources(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        self.inspection.list_sources().await
    }

    /// Get detailed information about a specific source
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let source_info = core.get_source_info_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    /// println!("Source type: {}", source_info.source_type);
    /// println!("Status: {:?}", source_info.status);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_source_info_by_name(&self, name: &ComponentName) -> Result<SourceRuntime> {
        let id = self.resolve_component_name(name, "source")?;
        self.get_source_info_by_id(&id).await
    }

    /// Get detailed source information by immutable UUID.
    pub async fn get_source_info_by_id(&self, id: &ComponentId) -> Result<SourceRuntime> {
        self.inspection.get_source_info_by_id(id).await
    }

    /// Get the current status of a specific source
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let status = core.get_source_status_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    /// println!("Source status: {:?}", status);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_source_status_by_name(&self, name: &ComponentName) -> Result<ComponentStatus> {
        let id = self.resolve_component_name(name, "source")?;
        self.get_source_status_by_id(&id).await
    }

    /// Get source status by immutable UUID.
    pub async fn get_source_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.inspection.get_source_status_by_id(id).await
    }

    /// Get best-effort schema information for a specific source.
    pub async fn get_source_schema_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Option<SourceSchema>> {
        let id = self.resolve_component_name(name, "source")?;
        self.get_source_schema_by_id(&id).await
    }

    /// Get best-effort source schema information by immutable UUID.
    pub async fn get_source_schema_by_id(&self, id: &ComponentId) -> Result<Option<SourceSchema>> {
        self.inspection.get_source_schema_by_id(id).await
    }

    /// Get the merged graph schema across all registered sources and queries.
    pub async fn get_graph_schema(&self) -> Result<GraphSchema> {
        self.inspection.get_graph_schema().await
    }

    /// Get lifecycle events for a specific source as an async stream.
    ///
    /// Returns events in chronological order (oldest first). Up to 100 most recent
    /// events are retained per component.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_source_events_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    /// while let Some(event) = events.next().await {
    ///     println!("Event: {:?} - {:?}", event.status, event.message);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_source_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        let id = self.resolve_component_name(name, "source")?;
        self.get_source_events_by_id(&id).await
    }

    /// Get source lifecycle events by immutable UUID.
    pub async fn get_source_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_source_events_by_id(id).await
    }

    /// Get all lifecycle events across all sources as an async stream.
    ///
    /// Returns events sorted by timestamp (oldest first).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_all_source_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_all_source_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_all_source_events().await
    }

    /// Subscribe to live logs for a source.
    ///
    /// Returns the log history and a broadcast receiver for new logs.
    /// The receiver will receive new log messages as they are emitted by the source.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let (history, mut receiver) = core.subscribe_source_logs_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    ///
    /// // Print historical logs
    /// for log in history {
    ///     println!("[{:?}] {}", log.level, log.message);
    /// }
    ///
    /// // Listen for new logs
    /// while let Ok(log) = receiver.recv().await {
    ///     println!("[{:?}] {}", log.level, log.message);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn subscribe_source_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        let id = self.resolve_component_name(name, "source")?;
        self.subscribe_source_logs_by_id(&id).await
    }

    /// Subscribe to source logs by immutable UUID.
    pub async fn subscribe_source_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.inspection.subscribe_source_logs_by_id(id).await
    }

    /// Subscribe to live events for a source.
    ///
    /// Returns the event history (oldest first) and a broadcast receiver for new events
    /// as they occur. Events include lifecycle status changes such as Starting, Running,
    /// Error, Stopped.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> anyhow::Result<()> {
    /// let (history, mut receiver) = core.subscribe_source_events_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    ///
    /// // Print historical events
    /// for event in history {
    ///     println!("[{:?}] {:?}: {:?}", event.timestamp, event.status, event.message);
    /// }
    ///
    /// // Listen for new events
    /// while let Ok(event) = receiver.recv().await {
    ///     println!("[{:?}] {:?}: {:?}", event.timestamp, event.status, event.message);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn subscribe_source_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.resolve_component_name(name, "source")?;
        self.subscribe_source_events_by_id(&id).await
    }

    /// Subscribe to source lifecycle events by immutable UUID.
    pub async fn subscribe_source_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.inspection.subscribe_source_events_by_id(id).await
    }
}

#[cfg(test)]
mod tests {
    use crate::error::DrasiError;
    use crate::lib_core::DrasiLib;

    async fn build_and_start() -> DrasiLib {
        let core = DrasiLib::builder()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("test")
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();
        core
    }

    #[tokio::test]
    async fn remove_source_nonexistent_returns_error() {
        let core = build_and_start().await;
        let err = core
            .remove_source_by_name(
                &drasi_core_types::ComponentName::try_new("missing-source")
                    .expect("fixture component name"),
                false,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Removing a missing source name should fail lookup, got: {err:?}"
        );

        let missing = crate::config::ComponentId::generate();
        let err = core.remove_source_by_id(&missing, false).await.unwrap_err();

        assert!(
            matches!(err.classification(), DrasiError::OperationFailed { .. }),
            "Removing a missing source UUID should preserve the identity operation failure, got: {err:?}"
        );
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn get_source_status_nonexistent_returns_error() {
        let core = build_and_start().await;
        let err = core
            .get_source_status_by_name(
                &drasi_core_types::ComponentName::try_new("missing-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap_err();

        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Status of nonexistent source should return ComponentNotFound, got: {err:?}"
        );
        core.shutdown().await.unwrap();
    }
}
