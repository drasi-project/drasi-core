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

//! Reaction operations of [`DrasiLib`]: removing, starting, stopping and
//! inspecting graph reactions. Reactions are added as graph components.
//! `ComponentName` selectors are exact current reaction names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

use futures::stream::Stream;

use crate::component_events::{ComponentEvent, ComponentStatus};
use crate::config::{ComponentId, ReactionRuntime};
use crate::error::Result;
use crate::lib_core::component_ops::map_component_error;
use crate::lib_core::DrasiLib;
use crate::ComponentName;

impl DrasiLib {
    /// Removes the reaction with this name, stopping it first if it runs.
    ///
    /// Everything the reaction holds is erased: its stored state, checkpoints,
    /// progress, read positions and recovery metadata, and its plugin
    /// releases the external state it owns. A reaction that other components
    /// depend on is refused. See
    /// [`remove_component`](Self::remove_component) for idempotent removal
    /// with a request ID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of the `_by_id` method.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.remove_reaction_by_name(&drasi_lib::ComponentName::try_new("old-reaction")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn remove_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.remove_reaction_by_id(&id).await
    }

    /// Removes the reaction with this UUID, stopping it first if it runs, and
    /// erases everything it holds, as
    /// [`remove_reaction_by_name`](Self::remove_reaction_by_name) does.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if other components depend on it or the removal fails.
    pub async fn remove_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.remove_component(id, "reaction").await,
            "reaction",
            id,
            "remove",
        )
    }

    /// Starts the stopped or failed reaction with this name.
    ///
    /// A reaction whose query is stopped does not start it: the reaction waits
    /// for the query and starts when the query starts, and this call returns an
    /// error saying the startup is incomplete. See
    /// [`start_reaction_by_id`](Self::start_reaction_by_id).
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`start_reaction_by_id`](Self::start_reaction_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.start_reaction_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn start_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.start_reaction_by_id(&id).await
    }

    /// Starts the stopped or failed reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if it is already starting, running or stopping, it waits for a
    /// stopped query, or it fails to start.
    pub async fn start_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.start_component(id, "reaction").await,
            "reaction",
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed reaction with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`stop_reaction_by_id`](Self::stop_reaction_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.stop_reaction_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn stop_reaction_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.stop_reaction_by_id(&id).await
    }

    /// Stops the running, starting or failed reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if it cannot be stopped in its current state or it fails to stop.
    pub async fn stop_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.stop_component(id, "reaction").await,
            "reaction",
            id,
            "stop",
        )
    }

    /// Lists every reaction with its current status.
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
    /// let reactions = core.list_reactions().await?;
    /// for component in reactions {
    ///     println!("Reaction {}: {:?}", component.id, component.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn list_reactions(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        self.inspection.list_reactions().await
    }

    /// Returns the runtime information of the reaction with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`get_reaction_info_by_id`](Self::get_reaction_info_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let reaction_info = core.get_reaction_info_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
    /// println!("Reaction kind: {}", reaction_info.kind.as_deref().unwrap_or("none"));
    /// println!("Status: {:?}", reaction_info.status);
    /// println!("Inputs: {:?}", reaction_info.inputs);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_reaction_info_by_name(&self, name: &ComponentName) -> Result<ReactionRuntime> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.get_reaction_info_by_id(&id).await
    }

    /// Returns the runtime information of the reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no reaction has
    /// this UUID.
    pub async fn get_reaction_info_by_id(&self, id: &ComponentId) -> Result<ReactionRuntime> {
        self.inspection.get_reaction_info_by_id(id).await
    }

    /// Returns the current status of the reaction with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`get_reaction_status_by_id`](Self::get_reaction_status_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let status = core.get_reaction_status_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
    /// println!("Reaction status: {:?}", status);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_reaction_status_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<ComponentStatus> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.get_reaction_status_by_id(&id).await
    }

    /// Returns the current status of the reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no reaction has
    /// this UUID.
    pub async fn get_reaction_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.inspection.get_reaction_status_by_id(id).await
    }

    /// Returns the retained lifecycle events of the reaction with this name.
    ///
    /// The stream yields the retained history in chronological order (oldest
    /// first) and then ends; it does not follow new events. Up to
    /// [`DEFAULT_MAX_EVENTS_PER_COMPONENT`](crate::observability::DEFAULT_MAX_EVENTS_PER_COMPONENT)
    /// recent events are retained per component.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`get_reaction_events_by_id`](Self::get_reaction_events_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_reaction_events_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
    /// while let Some(event) = events.next().await {
    ///     println!("Event: {:?} - {:?}", event.status, event.message);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_reaction_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.get_reaction_events_by_id(&id).await
    }

    /// Returns the retained lifecycle events of the reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no reaction has
    /// this UUID.
    pub async fn get_reaction_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_reaction_events_by_id(id).await
    }

    /// Returns the retained lifecycle events of every reaction.
    ///
    /// The stream yields them sorted by timestamp (oldest first) and then ends.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.all_reaction_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn all_reaction_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.all_reaction_events().await
    }

    /// Returns the retained lifecycle events of every component.
    ///
    /// The stream yields the events of all sources, queries, reactions and
    /// other graph components sorted by timestamp (oldest first) and then ends.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.all_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{} ({:?}): {:?}", event.component_id, event.role, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn all_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.all_events().await
    }

    /// Subscribes to the captured logs of the reaction with this name.
    ///
    /// Returns the retained log history (oldest first) and a broadcast receiver
    /// for log messages emitted afterwards. A receiver that falls behind gets
    /// `RecvError::Lagged` and misses the overwritten messages.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`subscribe_reaction_logs_by_id`](Self::subscribe_reaction_logs_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let (history, mut receiver) = core.subscribe_reaction_logs_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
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
    pub async fn subscribe_reaction_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.subscribe_reaction_logs_by_id(&id).await
    }

    /// Subscribes to the captured logs of the reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no reaction has
    /// this UUID.
    pub async fn subscribe_reaction_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.inspection.subscribe_reaction_logs_by_id(id).await
    }

    /// Subscribes to the lifecycle events of the reaction with this name.
    ///
    /// Returns the retained event history (oldest first) and a broadcast
    /// receiver for events published afterwards, such as status changes to
    /// `Starting`, `Running`, `Error` or `Stopped`.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no reaction has this name, and otherwise the errors of
    /// [`subscribe_reaction_events_by_id`](Self::subscribe_reaction_events_by_id).
    pub async fn subscribe_reaction_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.subscribe_reaction_events_by_id(&id).await
    }

    /// Subscribes to the lifecycle events of the reaction with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no reaction has
    /// this UUID.
    pub async fn subscribe_reaction_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.inspection.subscribe_reaction_events_by_id(id).await
    }
}

#[cfg(test)]
mod tests {
    use crate::error::DrasiError;
    use crate::test_fixtures::creation::BuilderFixtures;
    use crate::{DrasiLib, Query};

    /// Build a started DrasiLib with a mock source and one query.
    async fn build_core_with_query() -> DrasiLib {
        let (builder, _source) = DrasiLib::builder()
            .with_query_factory(crate::graph::test_query_factory())
            .with_id("test")
            .with_application_source("test-source");
        let core = builder
            .build_with_queries([Query::cypher(
                drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .query("MATCH (n:Test) RETURN n")
            .with_input_by_name(
                drasi_core_types::ComponentName::try_new("test-source")
                    .expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .auto_start(false)
            .build()])
            .await
            .unwrap();
        core.start().await.unwrap();
        core
    }

    #[tokio::test]
    async fn remove_reaction_nonexistent_returns_error() {
        let core = build_core_with_query().await;

        let result = core
            .remove_reaction_by_name(
                &drasi_core_types::ComponentName::try_new("does-not-exist")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn get_reaction_status_nonexistent_returns_error() {
        let core = build_core_with_query().await;

        let result = core
            .get_reaction_status_by_name(
                &drasi_core_types::ComponentName::try_new("ghost-reaction")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "expected ComponentNotFound, got: {err:?}"
        );
    }
}
