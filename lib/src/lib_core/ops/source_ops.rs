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

//! Source operations of [`DrasiLib`]: removing, starting, stopping and
//! inspecting graph sources. Sources are added as graph components.
//! `ComponentName` selectors are exact current source names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

use futures::stream::Stream;

use crate::component_events::{ComponentEvent, ComponentStatus};
use crate::config::{ComponentId, SourceRuntime};
use crate::error::Result;
use crate::lib_core::component_ops::map_component_error;
use crate::lib_core::DrasiLib;
use crate::schema::{GraphSchema, SourceSchema};
use crate::ComponentName;

impl DrasiLib {
    /// Removes the source with this name, stopping it first if it runs.
    ///
    /// Everything the source holds is erased: its stored state, checkpoints,
    /// progress, read positions and recovery metadata, and its plugin
    /// releases the external state it owns. A source that other components
    /// depend on is refused. See
    /// [`remove_component`](Self::remove_component) for idempotent removal
    /// with a request ID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of the `_by_id` method.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.remove_source_by_name(&drasi_lib::ComponentName::try_new("old-source")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn remove_source_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "source")?;
        self.remove_source_by_id(&id).await
    }

    /// Removes the source with this UUID, stopping it first if it runs, and
    /// erases everything it holds, as
    /// [`remove_source_by_name`](Self::remove_source_by_name) does.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if other components depend on it or the removal fails.
    pub async fn remove_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.remove_component(id, "source").await,
            "source",
            id,
            "remove",
        )
    }

    /// Starts the stopped or failed source with this name.
    ///
    /// See [`start_source_by_id`](Self::start_source_by_id).
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`start_source_by_id`](Self::start_source_by_id).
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

    /// Starts the stopped or failed source with this UUID.
    ///
    /// Use a `ComponentId` obtained from an acceptance receipt or
    /// [`Self::component_by_name`]; a UUID-shaped name passed to
    /// [`Self::start_source_by_name`] is always a source name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if it is already starting, running or stopping, or it fails to
    /// start.
    pub async fn start_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.start_component(id, "source").await,
            "source",
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed source with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`stop_source_by_id`](Self::stop_source_by_id).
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

    /// Stops the running, starting or failed source with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if it cannot be stopped in its current state or it fails to stop.
    pub async fn stop_source_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.stop_component(id, "source").await,
            "source",
            id,
            "stop",
        )
    }

    /// Lists every source with its current status.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized, or an error if the graph state cannot
    /// be read.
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

    /// Returns the runtime information of the source with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`get_source_info_by_id`](Self::get_source_info_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let source_info = core.get_source_info_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
    /// println!("Source kind: {}", source_info.kind.as_deref().unwrap_or("none"));
    /// println!("Status: {:?}", source_info.status);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_source_info_by_name(&self, name: &ComponentName) -> Result<SourceRuntime> {
        let id = self.resolve_component_name(name, "source")?;
        self.get_source_info_by_id(&id).await
    }

    /// Returns the runtime information of the source with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no source has
    /// this UUID.
    pub async fn get_source_info_by_id(&self, id: &ComponentId) -> Result<SourceRuntime> {
        self.inspection.get_source_info_by_id(id).await
    }

    /// Returns the current status of the source with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`get_source_status_by_id`](Self::get_source_status_by_id).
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

    /// Returns the current status of the source with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no source has
    /// this UUID.
    pub async fn get_source_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.inspection.get_source_status_by_id(id).await
    }

    /// Returns the source-data schema of the source with this name.
    ///
    /// A source without schema discovery returns `None`.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`get_source_schema_by_id`](Self::get_source_schema_by_id).
    pub async fn get_source_schema_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Option<SourceSchema>> {
        let id = self.resolve_component_name(name, "source")?;
        self.get_source_schema_by_id(&id).await
    }

    /// Returns the source-data schema of the source with this UUID.
    ///
    /// A source without schema discovery returns `None`; discovery and
    /// lifecycle errors remain errors.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized, no source has this
    /// UUID, or discovery fails.
    pub async fn get_source_schema_by_id(&self, id: &ComponentId) -> Result<Option<SourceSchema>> {
        self.inspection.get_source_schema_by_id(id).await
    }

    /// Returns the graph schema merged across every source and query.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or a source's
    /// schema discovery fails.
    pub async fn graph_schema(&self) -> Result<GraphSchema> {
        self.inspection.graph_schema().await
    }

    /// Returns the retained lifecycle events of the source with this name.
    ///
    /// The stream yields the retained history in chronological order (oldest
    /// first) and then ends; it does not follow new events. Up to
    /// [`DEFAULT_MAX_EVENTS_PER_COMPONENT`](crate::observability::DEFAULT_MAX_EVENTS_PER_COMPONENT)
    /// recent events are retained per component.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`get_source_events_by_id`](Self::get_source_events_by_id).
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

    /// Returns the retained lifecycle events of the source with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no source has
    /// this UUID.
    pub async fn get_source_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_source_events_by_id(id).await
    }

    /// Returns the retained lifecycle events of every source.
    ///
    /// The stream yields them sorted by timestamp (oldest first) and then ends.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.all_source_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn all_source_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.all_source_events().await
    }

    /// Subscribes to the captured logs of the source with this name.
    ///
    /// Returns the retained log history (oldest first) and a broadcast receiver
    /// for log messages emitted afterwards. A receiver that falls behind gets
    /// `RecvError::Lagged` and misses the overwritten messages.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`subscribe_source_logs_by_id`](Self::subscribe_source_logs_by_id).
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

    /// Subscribes to the captured logs of the source with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no source has
    /// this UUID.
    pub async fn subscribe_source_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.inspection.subscribe_source_logs_by_id(id).await
    }

    /// Subscribes to the lifecycle events of the source with this name.
    ///
    /// Returns the retained event history (oldest first) and a broadcast
    /// receiver for events published afterwards, such as status changes to
    /// `Starting`, `Running`, `Error` or `Stopped`.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no source has this name, and otherwise the errors of
    /// [`subscribe_source_events_by_id`](Self::subscribe_source_events_by_id).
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

    /// Subscribes to the lifecycle events of the source with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no source has
    /// this UUID.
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
            .with_query_factory(crate::graph::test_query_factory())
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
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Removing a missing source name should fail lookup, got: {err:?}"
        );

        let missing = crate::config::ComponentId::generate();
        let err = core.remove_source_by_id(&missing).await.unwrap_err();

        assert!(
            matches!(err.classification(), DrasiError::ComponentNotFound { .. }),
            "Removing a missing source UUID should fail lookup like inspection, got: {err:?}"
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
