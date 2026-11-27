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

use std::sync::Arc;

use futures::stream::{self, Stream};

use crate::component_events::ComponentEvent;
use crate::computation::runtime::Runtime;
use crate::config::{DrasiLibConfig, RuntimeConfig};
use crate::error::{DrasiError, OperationSubject};
use crate::state_guard::StateGuard;
use crate::{ComponentId, ComponentName};

/// Classify an `anyhow::Error` from a manager call: if it wraps a
/// `ComponentNotFoundError`, return `ComponentNotFound`; otherwise preserve
/// the real failure as `OperationFailed`.
fn classify_component_error(
    e: anyhow::Error,
    component_type: &str,
    component_id: &ComponentId,
    operation: &str,
) -> DrasiError {
    if let Some(not_found) = e.downcast_ref::<crate::error::ComponentNotFoundError>() {
        DrasiError::component_not_found_by_id(not_found.component_type, &not_found.component_id)
    } else {
        DrasiError::operation_failed(
            component_type,
            OperationSubject::Id(component_id.clone()),
            operation,
            e.to_string(),
        )
        .with_cause(e)
    }
}

/// Inspection API for querying server state and component information
///
/// This module provides all inspection/listing methods for sources, queries, and reactions,
/// separated from the main server core lifecycle management.
#[derive(Clone)]
pub struct InspectionAPI {
    state_guard: StateGuard,
    config: Arc<RuntimeConfig>,
    computation: Arc<Runtime>,
}

impl InspectionAPI {
    pub(crate) fn new(
        computation: Arc<Runtime>,
        state_guard: StateGuard,
        config: Arc<RuntimeConfig>,
    ) -> Self {
        Self {
            state_guard,
            config,
            computation,
        }
    }

    // ============================================================================
    // Source Inspection Methods
    // ============================================================================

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
    pub async fn list_sources(
        &self,
    ) -> crate::error::Result<Vec<crate::config::ComponentListEntry>> {
        self.state_guard.require_initialized()?;
        Ok(self.computation.list_components("source").await?)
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
    pub async fn get_source_info_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::config::SourceRuntime> {
        self.state_guard.require_initialized()?;
        self.computation
            .source_info(id)
            .await
            .map_err(|e| classify_component_error(e, "source", id, "get_info"))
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
    pub async fn get_source_status_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        self.computation
            .component_status(id, "source")
            .await
            .map_err(|e| classify_component_error(e, "source", id, "get_status"))
    }

    /// Get best-effort schema information for a specific source.
    pub async fn get_source_schema_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<Option<crate::schema::SourceSchema>> {
        self.state_guard.require_initialized()?;
        self.computation
            .source_schema(id)
            .await
            .map_err(|e| classify_component_error(e, "source", id, "get_schema"))
    }

    /// Get the merged graph schema across all registered sources and queries.
    pub async fn get_graph_schema(&self) -> crate::error::Result<crate::schema::GraphSchema> {
        self.state_guard.require_initialized()?;
        Ok(self.computation.graph_schema().await?)
    }

    // ============================================================================
    // Query Inspection Methods
    // ============================================================================

    /// List all queries with their current status
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let queries = core.list_queries().await?;
    /// for component in queries {
    ///     println!("Query {}: {:?}", component.id, component.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn list_queries(
        &self,
    ) -> crate::error::Result<Vec<crate::config::ComponentListEntry>> {
        self.state_guard.require_initialized()?;
        Ok(self.computation.list_components("query").await?)
    }

    /// Get detailed information about a specific query
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let query_info = core.get_query_info_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// println!("Query: {}", query_info.query);
    /// println!("Status: {:?}", query_info.status);
    /// println!("Inputs: {:?}", query_info.inputs);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_query_info_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::config::QueryRuntime> {
        self.state_guard.require_initialized()?;
        self.computation
            .query_info(id)
            .await
            .map_err(|e| classify_component_error(e, "query", id, "get_info"))
    }

    /// Get the current status of a specific query
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let status = core.get_query_status_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// println!("Query status: {:?}", status);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_query_status_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        self.computation
            .component_status(id, "query")
            .await
            .map_err(|e| classify_component_error(e, "query", id, "get_status"))
    }

    /// Get the current result set for a running query
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let results = core.get_query_results_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// println!("Current results: {} items", results.len());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_query_results_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<Vec<serde_json::Value>> {
        self.state_guard.require_initialized()?;

        // Check preconditions explicitly instead of parsing error strings.
        // First verify the query exists via its status.
        let status = self.get_query_status_by_id(id).await?;

        if status != crate::component_events::ComponentStatus::Running {
            return Err(DrasiError::invalid_state(format!(
                "Query '{id}' is not running"
            )));
        }

        let query = self
            .computation
            .query_instance(id)
            .await
            .map_err(|error| classify_component_error(error, "query", id, "get_results"))?;
        crate::queries::Query::fetch_snapshot(query.as_ref())
            .await
            .map(|snapshot| snapshot.to_vec())
            .map_err(|e| {
                DrasiError::operation_failed(
                    "query",
                    OperationSubject::Id(id.clone()),
                    "get_results",
                    e.to_string(),
                )
                .with_cause(e)
            })
    }

    /// Get the full configuration for a specific query
    ///
    /// This returns the complete query configuration including all fields like auto_start and joins,
    /// unlike `get_query_info_by_id()` which only returns runtime information.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let config = core.get_query_config_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// println!("Auto-start: {}", config.auto_start);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_query_config_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::config::AssignedQueryConfig> {
        self.state_guard.require_initialized()?;
        self.computation
            .query_configuration(id)
            .await
            .map_err(|error| classify_component_error(error, "query", id, "get_config"))
    }

    // ============================================================================
    // Reaction Inspection Methods
    // ============================================================================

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
    pub async fn list_reactions(
        &self,
    ) -> crate::error::Result<Vec<crate::config::ComponentListEntry>> {
        self.state_guard.require_initialized()?;
        Ok(self.computation.list_components("reaction").await?)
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
    pub async fn get_reaction_info_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::config::ReactionRuntime> {
        self.state_guard.require_initialized()?;
        self.computation
            .reaction_info(id)
            .await
            .map_err(|e| classify_component_error(e, "reaction", id, "get_info"))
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
    pub async fn get_reaction_status_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        self.computation
            .component_status(id, "reaction")
            .await
            .map_err(|e| classify_component_error(e, "reaction", id, "get_status"))
    }

    // ============================================================================
    // Full Configuration Snapshot
    // ============================================================================

    /// Get a complete configuration snapshot of all components
    ///
    /// Returns the full server configuration including all queries with their complete configurations.
    /// Note: Sources and reactions are now instance-only and don't have stored configs.
    /// Use `list_sources()` and `list_reactions()` to get runtime information about these components.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let config = core.get_current_config().await?;
    /// println!("Server has {} queries", config.queries.len());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_current_config(&self) -> crate::error::Result<DrasiLibConfig> {
        self.state_guard.require_initialized()?;

        Ok(DrasiLibConfig {
            id: self.config.id.clone(),
            allow_external_component_ids: self.config.allow_external_component_ids,
            priority_queue_capacity: self.config.global_priority_queue_capacity,
            dispatch_buffer_capacity: self.config.global_dispatch_buffer_capacity,
            activation_timeout_secs: self.config.activation_timeout_secs,
            startup_timeout_secs: self.config.startup_timeout_secs,
            shutdown_timeout_secs: self.config.shutdown_timeout_secs,
            construction_timeout_secs: self.config.construction_timeout_secs,
            resource_construction_timeout_secs: self.config.resource_construction_timeout_secs,
            cleanup_timeout_secs: self.config.cleanup_timeout_secs,
            feedback_shutdown: self.config.feedback_shutdown,
            storage_backends: self.config.storage_backends.clone(),
            queries: self
                .computation
                .query_configurations()
                .await?
                .into_iter()
                .map(crate::config::AssignedQueryConfig::into_authoring)
                .collect(),
        })
    }

    // ============================================================================
    // Component Event History Methods
    // ============================================================================

    /// Get events for a specific source as an async stream.
    ///
    /// Returns events in chronological order (oldest first).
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
    pub async fn get_source_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(self.computation.component_events(id).await))
    }

    /// Get events for a specific query as an async stream.
    ///
    /// Returns events in chronological order (oldest first).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_query_events_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// while let Some(event) = events.next().await {
    ///     println!("Event: {:?} - {:?}", event.status, event.message);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_query_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(self.computation.component_events(id).await))
    }

    /// Get events for a specific reaction as an async stream.
    ///
    /// Returns events in chronological order (oldest first).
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
    pub async fn get_reaction_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(self.computation.component_events(id).await))
    }

    /// Get all events across all sources as an async stream.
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
    pub async fn get_all_source_events(
        &self,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(
            self.computation
                .events(Some(crate::ComponentType::Source))
                .await,
        ))
    }

    /// Get all events across all queries as an async stream.
    ///
    /// Returns events sorted by timestamp (oldest first).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_all_query_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_all_query_events(
        &self,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(
            self.computation
                .events(Some(crate::ComponentType::Query))
                .await,
        ))
    }

    /// Get all events across all reactions as an async stream.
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
    pub async fn get_all_reaction_events(
        &self,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(
            self.computation
                .events(Some(crate::ComponentType::Reaction))
                .await,
        ))
    }

    /// Get all events across all components (sources, queries, reactions) as an async stream.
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
    pub async fn get_all_events(&self) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        Ok(stream::iter(self.computation.events(None).await))
    }

    // ============================================================================
    // Log Subscription Methods
    // ============================================================================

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
    pub async fn subscribe_source_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.state_guard.require_initialized()?;
        self.computation
            .subscribe_logs(id, "source")
            .await
            .map_err(|error| classify_component_error(error, "source", id, "subscribe_logs"))
    }

    /// Subscribe to live logs for a query.
    ///
    /// Returns the log history and a broadcast receiver for new logs.
    /// The receiver will receive new log messages as they are emitted by the query.
    pub async fn subscribe_query_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.state_guard.require_initialized()?;
        self.computation
            .subscribe_logs(id, "query")
            .await
            .map_err(|error| classify_component_error(error, "query", id, "subscribe_logs"))
    }

    /// Subscribe to live logs for a reaction.
    ///
    /// Returns the log history and a broadcast receiver for new logs.
    /// The receiver will receive new log messages as they are emitted by the reaction.
    pub async fn subscribe_reaction_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.state_guard.require_initialized()?;
        self.computation
            .subscribe_logs(id, "reaction")
            .await
            .map_err(|error| classify_component_error(error, "reaction", id, "subscribe_logs"))
    }

    /// Subscribe to live events for a source.
    ///
    /// Returns the event history and a broadcast receiver for new events.
    /// The receiver will receive new lifecycle events as they occur (e.g., status changes).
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
    pub async fn subscribe_source_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.state_guard.require_initialized()?;
        self.computation
            .subscribe_events(id, "source")
            .await
            .map_err(|error| classify_component_error(error, "source", id, "subscribe_events"))
    }

    /// Subscribe to live events for a query.
    ///
    /// Returns the event history and a broadcast receiver for new events.
    /// The receiver will receive new lifecycle events as they occur (e.g., status changes).
    pub async fn subscribe_query_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.state_guard.require_initialized()?;
        self.computation
            .subscribe_events(id, "query")
            .await
            .map_err(|error| classify_component_error(error, "query", id, "subscribe_events"))
    }

    /// Subscribe to live events for a reaction.
    ///
    /// Returns the event history and a broadcast receiver for new events.
    /// The receiver will receive new lifecycle events as they occur (e.g., status changes).
    pub async fn subscribe_reaction_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.state_guard.require_initialized()?;
        self.computation
            .subscribe_events(id, "reaction")
            .await
            .map_err(|error| classify_component_error(error, "reaction", id, "subscribe_events"))
    }

    // ============================================================================
    // Metrics Inspection Methods
    // ============================================================================

    /// Get per-query output metrics for a specific query.
    ///
    /// # Errors
    /// Returns `DrasiError::ComponentNotFound` if the query does not exist or
    /// has no metrics attached.
    /// Returns `DrasiError::InvalidState` if the system is not initialized.
    pub async fn get_query_output_metrics_by_id(
        &self,
        query_id: &ComponentId,
    ) -> crate::error::Result<crate::metrics::QueryOutputMetricsSnapshot> {
        self.state_guard.require_initialized()?;
        self.computation
            .query_instance(query_id)
            .await
            .and_then(|query| {
                query
                    .output_metrics()
                    .map(|metrics| metrics.snapshot())
                    .ok_or_else(|| {
                        anyhow::anyhow!("Query '{query_id}' does not expose output metrics")
                    })
            })
            .map_err(|error| classify_component_error(error, "query", query_id, "get_metrics"))
    }

    /// Get per-reaction metrics for a specific reaction.
    ///
    /// Returns a map from query_id to its `ReactionMetricsSnapshot`.
    ///
    /// # Errors
    /// Returns `DrasiError::ComponentNotFound` if the reaction does not exist.
    /// Returns `DrasiError::InvalidState` if the system is not initialized.
    pub async fn get_reaction_metrics_by_id(
        &self,
        reaction_id: &ComponentId,
    ) -> crate::error::Result<
        std::collections::HashMap<ComponentId, crate::metrics::ReactionMetricsSnapshot>,
    > {
        self.state_guard.require_initialized()?;
        self.computation
            .reaction_metrics(reaction_id)
            .await
            .map_err(|error| {
                classify_component_error(error, "reaction", reaction_id, "get_metrics")
            })
    }

    /// Get global lifecycle metrics.
    ///
    /// # Errors
    /// Returns `DrasiError::InvalidState` if the system is not initialized.
    pub async fn get_lifecycle_metrics(
        &self,
    ) -> crate::error::Result<crate::metrics::LifecycleMetricsSnapshot> {
        self.state_guard.require_initialized()?;
        Ok(self.computation.lifecycle_metrics.snapshot())
    }

    pub async fn get_source_info_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::config::SourceRuntime> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("source"))?;
        self.get_source_info_by_id(&id).await
    }

    pub async fn get_source_status_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("source"))?;
        self.get_source_status_by_id(&id).await
    }

    pub async fn get_source_schema_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<Option<crate::schema::SourceSchema>> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("source"))?;
        self.get_source_schema_by_id(&id).await
    }

    pub async fn get_query_info_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::config::QueryRuntime> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.get_query_info_by_id(&id).await
    }

    pub async fn get_query_status_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.get_query_status_by_id(&id).await
    }

    pub async fn get_query_results_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<Vec<serde_json::Value>> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.get_query_results_by_id(&id).await
    }

    pub async fn get_query_config_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::config::AssignedQueryConfig> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.get_query_config_by_id(&id).await
    }

    pub async fn get_reaction_info_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::config::ReactionRuntime> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_info_by_id(&id).await
    }

    pub async fn get_reaction_status_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::component_events::ComponentStatus> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_status_by_id(&id).await
    }

    pub async fn get_source_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("source"))?;
        self.get_source_events_by_id(&id).await
    }

    pub async fn get_query_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.get_query_events_by_id(&id).await
    }

    pub async fn get_reaction_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<impl Stream<Item = ComponentEvent>> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_events_by_id(&id).await
    }

    pub async fn subscribe_source_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("source"))?;
        self.subscribe_source_logs_by_id(&id).await
    }

    pub async fn subscribe_query_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.subscribe_query_logs_by_id(&id).await
    }

    pub async fn subscribe_reaction_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("reaction"))?;
        self.subscribe_reaction_logs_by_id(&id).await
    }

    pub async fn subscribe_source_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("source"))?;
        self.subscribe_source_events_by_id(&id).await
    }

    pub async fn subscribe_query_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.subscribe_query_events_by_id(&id).await
    }

    pub async fn subscribe_reaction_events_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("reaction"))?;
        self.subscribe_reaction_events_by_id(&id).await
    }

    pub async fn get_query_output_metrics_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<crate::metrics::QueryOutputMetricsSnapshot> {
        self.state_guard.require_initialized()?;
        let id = self.computation.component_id_by_name(name, Some("query"))?;
        self.get_query_output_metrics_by_id(&id).await
    }

    pub async fn get_reaction_metrics_by_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<
        std::collections::HashMap<ComponentId, crate::metrics::ReactionMetricsSnapshot>,
    > {
        self.state_guard.require_initialized()?;
        let id = self
            .computation
            .component_id_by_name(name, Some("reaction"))?;
        self.get_reaction_metrics_by_id(&id).await
    }
}

#[cfg(test)]
mod tests {
    use crate::builder::Query;
    use crate::channels::*;
    use crate::error::DrasiError;
    use crate::lib_core::DrasiLib;
    use crate::sources::tests::TestMockSource;
    use crate::test_helpers::creation::{BuilderFixtures, CoreFixtures};

    use async_trait::async_trait;
    use std::collections::HashMap;

    // ========================================================================
    // Mock reaction for testing
    // ========================================================================

    struct TestMockReaction {
        id: drasi_core_types::ComponentId,
        queries: Vec<drasi_computation_contracts::ComponentReference>,
        auto_start: bool,
        status_handle: crate::component_graph::ComponentStatusHandle,
    }

    impl TestMockReaction {
        fn fixture(
            name: drasi_core_types::ComponentName,
            queries: Vec<String>,
            auto_start: bool,
        ) -> crate::test_helpers::creation::ReactionFixture<Self> {
            crate::test_helpers::creation::ReactionFixture::new(
                name,
                queries
                    .into_iter()
                    .map(|name| {
                        crate::config::ComponentReference::by_name(
                            drasi_core_types::ComponentName::try_new(name)
                                .expect("fixture component name"),
                        )
                    })
                    .collect(),
                auto_start,
                move |id, inputs| {
                    Ok(Self::new(
                        id,
                        inputs
                            .into_iter()
                            .map(crate::config::ComponentReference::by_id)
                            .collect(),
                        auto_start,
                    ))
                },
            )
        }

        fn new(
            id: drasi_core_types::ComponentId,
            queries: Vec<drasi_computation_contracts::ComponentReference>,
            auto_start: bool,
        ) -> Self {
            let status_handle = crate::component_graph::ComponentStatusHandle::new(id.clone());
            Self {
                id,
                queries,
                auto_start,
                status_handle,
            }
        }
    }

    #[async_trait]
    impl crate::reactions::Reaction for TestMockReaction {
        fn id(&self) -> &drasi_core_types::ComponentId {
            &self.id
        }

        fn type_name(&self) -> &str {
            "mock"
        }

        fn properties(&self) -> HashMap<String, serde_json::Value> {
            HashMap::new()
        }

        fn query_inputs(&self) -> Vec<drasi_computation_contracts::ComponentReference> {
            self.queries.clone()
        }

        fn auto_start(&self) -> bool {
            self.auto_start
        }

        async fn bind_runtime_context(&self, context: crate::context::ReactionRuntimeContext) {
            self.status_handle.wire(context.update_tx.clone()).await;
        }

        async fn start(&self) -> anyhow::Result<()> {
            self.status_handle
                .set_status(
                    ComponentStatus::Starting,
                    Some("Starting reaction".to_string()),
                )
                .await;
            self.status_handle
                .set_status(
                    ComponentStatus::Running,
                    Some("Reaction started".to_string()),
                )
                .await;
            Ok(())
        }

        async fn stop(&self) -> anyhow::Result<()> {
            self.status_handle
                .set_status(
                    ComponentStatus::Stopping,
                    Some("Stopping reaction".to_string()),
                )
                .await;
            self.status_handle
                .set_status(
                    ComponentStatus::Stopped,
                    Some("Reaction stopped".to_string()),
                )
                .await;
            Ok(())
        }

        async fn status(&self) -> ComponentStatus {
            self.status_handle.get_status().await
        }

        async fn enqueue_query_result(&self, _result: QueryResult) -> anyhow::Result<()> {
            Ok(())
        }
    }

    // ========================================================================
    // Helpers
    // ========================================================================

    async fn build_and_start() -> DrasiLib {
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("test")
            .build()
            .await
            .unwrap();
        core.start().await.unwrap();
        core
    }

    async fn build_with_source_and_query() -> DrasiLib {
        let source = TestMockSource::fixture("test-source", true);
        let core = DrasiLib::builder()
            .with_query_factory(
                crate::computation::v1::FactoryRegistry::standard()
                    .get(
                        &crate::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .with_id("test")
            .with_source_fixture(source)
            .with_query(
                Query::cypher(
                    drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
                )
                .query("MATCH (n:Test) RETURN n")
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("test-source")
                        .expect("fixture component name"),
                )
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

    // ========================================================================
    // list_sources
    // ========================================================================

    #[tokio::test]
    async fn list_sources_empty() {
        let core = build_and_start().await;
        let sources = core.list_sources().await.unwrap();
        assert!(sources.is_empty(), "No sources initially");
    }

    #[tokio::test]
    async fn list_sources_after_adding() {
        let core = build_and_start().await;
        let s1 = TestMockSource::fixture("src-a", false);
        let s2 = TestMockSource::fixture("src-b", false);
        core.add_source_fixture(s1).await.unwrap();
        core.add_source_fixture(s2).await.unwrap();

        let sources = core.list_sources().await.unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources
            .iter()
            .any(|entry| entry.name == crate::ComponentName::try_new("src-a").unwrap()));
        assert!(sources
            .iter()
            .any(|entry| entry.name == crate::ComponentName::try_new("src-b").unwrap()));
    }

    // ========================================================================
    // get_source_status
    // ========================================================================

    #[tokio::test]
    async fn get_source_status_found() {
        let core = build_and_start().await;
        let source = TestMockSource::fixture("status-src", false);
        core.add_source_fixture(source).await.unwrap();

        let status = core
            .get_source_status_by_name(
                &drasi_core_types::ComponentName::try_new("status-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        assert_eq!(status, ComponentStatus::Added);
    }

    #[tokio::test]
    async fn get_source_status_not_found() {
        let core = build_and_start().await;
        let err = core
            .get_source_status_by_name(
                &drasi_core_types::ComponentName::try_new("nonexistent")
                    .expect("fixture component name"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Expected ComponentNotFound, got: {err:?}"
        );
    }

    // ========================================================================
    // list_queries
    // ========================================================================

    #[tokio::test]
    async fn list_queries_empty() {
        let core = build_and_start().await;
        let queries = core.list_queries().await.unwrap();
        assert!(queries.is_empty(), "No queries initially");
    }

    #[tokio::test]
    async fn list_queries_after_adding() {
        let core = build_with_source_and_query().await;
        let queries = core.list_queries().await.unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(
            queries[0].name,
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        );
    }

    // ========================================================================
    // get_query_status
    // ========================================================================

    #[tokio::test]
    async fn get_query_status_found() {
        let core = build_with_source_and_query().await;
        let status = core
            .get_query_status_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .await
            .unwrap();
        assert_eq!(status, ComponentStatus::Added);
    }

    #[tokio::test]
    async fn get_query_status_not_found() {
        let core = build_and_start().await;
        let err = core
            .get_query_status_by_name(
                &drasi_core_types::ComponentName::try_new("nonexistent")
                    .expect("fixture component name"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Expected ComponentNotFound, got: {err:?}"
        );
    }

    // ========================================================================
    // list_reactions
    // ========================================================================

    #[tokio::test]
    async fn list_reactions_empty() {
        let core = build_and_start().await;
        let reactions = core.list_reactions().await.unwrap();
        assert!(reactions.is_empty(), "No reactions initially");
    }

    #[tokio::test]
    async fn list_reactions_after_adding() {
        let core = build_with_source_and_query().await;
        let reaction = TestMockReaction::fixture(
            drasi_core_types::ComponentName::try_new("r1").expect("fixture component name"),
            vec!["q1".into()],
            false,
        );
        core.add_reaction_fixture(reaction).await.unwrap();

        let reactions = core.list_reactions().await.unwrap();
        assert_eq!(reactions.len(), 1);
        assert_eq!(
            reactions[0].name,
            drasi_core_types::ComponentName::try_new("r1").expect("fixture component name")
        );
    }

    // ========================================================================
    // get_reaction_status
    // ========================================================================

    #[tokio::test]
    async fn get_reaction_status_found() {
        let core = build_with_source_and_query().await;
        let reaction = TestMockReaction::fixture(
            drasi_core_types::ComponentName::try_new("r1").expect("fixture component name"),
            vec!["q1".into()],
            false,
        );
        core.add_reaction_fixture(reaction).await.unwrap();

        let status = core
            .get_reaction_status_by_name(
                &drasi_core_types::ComponentName::try_new("r1").expect("fixture component name"),
            )
            .await
            .unwrap();
        assert_eq!(status, ComponentStatus::Added);
    }

    #[tokio::test]
    async fn get_reaction_status_not_found() {
        let core = build_and_start().await;
        let err = core
            .get_reaction_status_by_name(
                &drasi_core_types::ComponentName::try_new("nonexistent")
                    .expect("fixture component name"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Expected ComponentNotFound, got: {err:?}"
        );
    }

    // ========================================================================
    // get_current_config
    // ========================================================================

    #[tokio::test]
    async fn get_current_config_returns_snapshot() {
        let core = build_with_source_and_query().await;
        let config = core.get_current_config().await.unwrap();
        assert_eq!(config.id, "test");
        assert_eq!(config.queries.len(), 1);
        assert_eq!(
            config.queries[0].id.as_ref(),
            Some(
                core.component_by_name(
                    &drasi_core_types::ComponentName::try_new("q1")
                        .expect("fixture component name")
                )
                .unwrap()
                .id()
            )
        );
        assert_eq!(
            config.queries[0].name,
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        );
    }

    #[tokio::test]
    async fn get_current_config_empty_queries() {
        let core = build_and_start().await;
        let config = core.get_current_config().await.unwrap();
        assert_eq!(config.id, "test");
        assert!(config.queries.is_empty());
    }

    // ========================================================================
    // subscribe_source_logs — returns history + receiver
    // ========================================================================

    #[tokio::test]
    async fn subscribe_source_logs_returns_history_and_receiver() {
        let core = build_and_start().await;
        let source = TestMockSource::fixture("log-src", false);
        core.add_source_fixture(source).await.unwrap();

        let (history, _receiver) = core
            .subscribe_source_logs_by_name(
                &drasi_core_types::ComponentName::try_new("log-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        // Freshly added source should have no log history yet
        assert!(history.is_empty(), "No logs emitted yet");
    }

    #[tokio::test]
    async fn subscribe_source_logs_not_found() {
        let core = build_and_start().await;
        let err = core
            .subscribe_source_logs_by_name(
                &drasi_core_types::ComponentName::try_new("ghost").expect("fixture component name"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Expected ComponentNotFound, got: {err:?}"
        );
    }

    // ========================================================================
    // subscribe_source_events — returns history + receiver
    // ========================================================================

    #[tokio::test]
    async fn subscribe_source_events_returns_history_and_receiver() {
        let core = build_and_start().await;
        let source = TestMockSource::fixture("event-src", false);
        core.add_source_fixture(source).await.unwrap();

        let (history, _receiver) = core
            .subscribe_source_events_by_name(
                &drasi_core_types::ComponentName::try_new("event-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        // Newly added source should have at least a Stopped event from registration
        // (or could be empty depending on implementation). Just verify it returns successfully.
        let _ = history;
    }

    #[tokio::test]
    async fn subscribe_source_events_not_found() {
        let core = build_and_start().await;
        let err = core
            .subscribe_source_events_by_name(
                &drasi_core_types::ComponentName::try_new("ghost").expect("fixture component name"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, DrasiError::ComponentNotFound { .. }),
            "Expected ComponentNotFound, got: {err:?}"
        );
    }
}
