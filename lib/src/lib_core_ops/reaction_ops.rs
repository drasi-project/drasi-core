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

//! Reaction management operations for DrasiLib
//!
//! This module provides reaction operations: removing, starting, stopping and
//! inspecting graph reactions. Reactions are added as graph components.
//! `ComponentName` selectors are exact current reaction names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

use futures::stream::Stream;

use crate::channels::{ComponentEvent, ComponentStatus};
use crate::component_ops::map_component_error;
use crate::config::{ComponentId, ReactionRuntime};
use crate::error::Result;
use crate::lib_core::DrasiLib;
use crate::ComponentName;

impl DrasiLib {
    /// Remove a reaction from a running server
    ///
    /// If the reaction is running, it will be stopped first before removal.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.remove_reaction_by_name(&drasi_lib::ComponentName::try_new("old-reaction")?, false).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn remove_reaction_by_name(&self, name: &ComponentName, cleanup: bool) -> Result<()> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.remove_reaction_by_id(&id, cleanup).await
    }

    /// Remove the reaction with the supplied immutable UUID.
    pub async fn remove_reaction_by_id(&self, id: &ComponentId, cleanup: bool) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.computation_runtime
                .remove_component(id, "reaction", cleanup)
                .await,
            "reaction",
            id,
            "remove",
        )
    }

    /// Start a stopped reaction
    ///
    /// This will create the necessary subscriptions to query result streams.
    /// Scoped query readers are supplied through the reaction's runtime context.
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

    /// Start the reaction with the supplied immutable UUID.
    pub async fn start_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.computation_runtime
                .start_component(id, "reaction")
                .await,
            "reaction",
            id,
            "start",
        )
    }

    /// Stop a running reaction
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

    /// Stop the reaction with the supplied immutable UUID.
    pub async fn stop_reaction_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.computation_runtime
                .stop_component(id, "reaction")
                .await,
            "reaction",
            id,
            "stop",
        )
    }

    /// List all reactions with their current status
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

    /// Get detailed information about a specific reaction
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let reaction_info = core.get_reaction_info_by_name(&drasi_lib::ComponentName::try_new("my-reaction")?).await?;
    /// println!("Reaction type: {}", reaction_info.reaction_type);
    /// println!("Status: {:?}", reaction_info.status);
    /// println!("Queries: {:?}", reaction_info.queries);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_reaction_info_by_name(&self, name: &ComponentName) -> Result<ReactionRuntime> {
        let id = self.resolve_component_name(name, "reaction")?;
        self.get_reaction_info_by_id(&id).await
    }

    /// Get detailed reaction information by immutable UUID.
    pub async fn get_reaction_info_by_id(&self, id: &ComponentId) -> Result<ReactionRuntime> {
        self.inspection.get_reaction_info_by_id(id).await
    }

    /// Get the current status of a specific reaction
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

    /// Get reaction status by immutable UUID.
    pub async fn get_reaction_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.inspection.get_reaction_status_by_id(id).await
    }

    /// Get lifecycle events for a specific reaction as an async stream.
    ///
    /// Returns events in chronological order (oldest first). Up to 100 most recent
    /// events are retained per component.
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

    /// Get reaction lifecycle events by immutable UUID.
    pub async fn get_reaction_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_reaction_events_by_id(id).await
    }

    /// Get all lifecycle events across all reactions as an async stream.
    ///
    /// Returns events sorted by timestamp (oldest first).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_all_reaction_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_all_reaction_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_all_reaction_events().await
    }

    /// Get all lifecycle events across all components (sources, queries, reactions) as an async stream.
    ///
    /// Returns events sorted by timestamp (oldest first).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_all_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{} ({:?}): {:?}", event.component_id, event.component_type, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_all_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_all_events().await
    }

    /// Subscribe to live logs for a reaction.
    ///
    /// Returns the log history and a broadcast receiver for new logs.
    /// The receiver will receive new log messages as they are emitted by the reaction.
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

    /// Subscribe to reaction logs by immutable UUID.
    pub async fn subscribe_reaction_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.inspection.subscribe_reaction_logs_by_id(id).await
    }

    /// Subscribe to live events for a reaction.
    ///
    /// Returns the event history (oldest first) and a broadcast receiver for new events
    /// as they occur. Events include lifecycle status changes such as Starting, Running,
    /// Error, Stopped.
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

    /// Subscribe to reaction lifecycle events by immutable UUID.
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
    use crate::test_helpers::creation::BuilderFixtures;
    use crate::{DrasiLib, Query};

    /// Build a started DrasiLib with a mock source and one query.
    async fn build_core_with_query() -> DrasiLib {
        let (builder, _source) = DrasiLib::builder()
            .with_query_factory(crate::computation::v1::test_query_factory())
            .with_id("test")
            .with_application_source("test-source");
        let core = builder
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("test-source")
                        .expect("fixture component name"),
                )
                .enable_bootstrap(false)
                .auto_start(false)
                .build()
                .unwrap(),
            )
            .build()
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
                false,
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
