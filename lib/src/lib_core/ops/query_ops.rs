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

//! Query operations of [`DrasiLib`]: declaring, updating, removing, starting,
//! stopping and inspecting queries and reading their results.
//! `ComponentName` selectors are exact current query names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

use futures::{stream::Stream, StreamExt};

use crate::component_events::{ComponentEvent, ComponentStatus};
use crate::config::{ComponentId, QueryConfig, QueryRuntime};
use crate::error::Result;
use crate::lib_core::component_ops::map_component_error;
use crate::lib_core::DrasiLib;
use crate::query_results::QueryResultSubscription;
use crate::ComponentName;

impl DrasiLib {
    /// Declares a query in the instance.
    ///
    /// Success confirms the declaration. Parsing, dependency validation,
    /// construction and activation run afterwards; their failures remain on the
    /// query's node. Use [`add_query_with_handle`](Self::add_query_with_handle)
    /// to await those outcomes. The instance needs a registered query factory
    /// ([`DrasiLibBuilder::with_query_factory`](crate::DrasiLibBuilder::with_query_factory)
    /// or [`register_query_factory`](Self::register_query_factory)).
    ///
    /// # Errors
    ///
    /// The errors of [`add_query_with_handle`](Self::add_query_with_handle).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::{DrasiLib, Query};
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.add_query(
    ///     Query::cypher(drasi_lib::ComponentName::try_new("new-query")?)
    ///         .query("MATCH (n) RETURN n")
    ///         .from_input_by_name(drasi_lib::ComponentName::try_new("source1")?)
    ///         .auto_start(true)
    ///         .build()?
    /// ).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn add_query(&self, query: QueryConfig) -> Result<()> {
        self.state_guard.require_initialized()?;
        self.add_query_with_handle(query).await.map(|_| ())
    }

    /// Declares a query and returns its generation-bound component handle.
    ///
    /// The original configuration is retained even when parsing or construction fails.
    /// A missing source is a visible dependency wait. Supplying it resumes the
    /// existing declaration without re-adding the query.
    /// Await `wait_created()` for validation and construction, or `wait_started()`
    /// for activation. Auto-start is requested only when the instance is running.
    /// `wait_started()` includes query bootstrap and actual `Running` readiness,
    /// while [`start_query_by_id`](Self::start_query_by_id) completes when the
    /// query is ready for subscribers.
    /// The handle also exposes restricted `control()` notifications and
    /// `set_control_handler()` for receiving them independently of query data.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if the
    ///   instance is not initialized.
    /// * [`DrasiError::Validation`](crate::DrasiError::Validation) if the
    ///   declaration itself is invalid (for example a bootstrap provider with
    ///   bootstrap disabled).
    /// * An [`OperationFailed`](crate::DrasiError::OperationFailed) error with
    ///   the cause if the query cannot be added, for example when no query
    ///   factory is registered or the name is taken. A graph rejection keeps its
    ///   [`GraphError`](crate::graph::GraphError), including the rejected
    ///   addition's recovery handle.
    pub async fn add_query_with_handle(
        &self,
        query: QueryConfig,
    ) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
        query
            .validate_declarations()
            .map_err(|error| crate::error::DrasiError::validation(error.to_string()))?;
        let name = query.name.clone();
        self.graph_runtime
            .add_query(query, self.is_running().await)
            .await
            .and_then(|handle| self.graph_runtime.public_handle(handle))
            .map_err(|error| {
                crate::DrasiError::operation_failed(
                    "query",
                    crate::error::OperationSubject::Name(name),
                    "add",
                    format!("{error:#}"),
                )
                .with_cause(error)
            })
    }

    /// Removes the query with this name, stopping it first if it runs.
    ///
    /// The query's stored state is always erased. A query that reactions or
    /// other components depend on is refused.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`remove_query_by_id`](Self::remove_query_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.remove_query_by_name(&drasi_lib::ComponentName::try_new("old-query")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn remove_query_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "query")?;
        self.remove_query_by_id(&id).await
    }

    /// Removes the query with this UUID, stopping it first if it runs.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if no query has this UUID, other components depend on it, or the
    /// removal fails.
    pub async fn remove_query_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.remove_component(id, "query", true).await,
            "query",
            id,
            "remove",
        )
    }

    /// Starts the stopped or failed query with this name.
    ///
    /// Starting connects the query to its inputs and bootstraps it when needed.
    /// See [`start_query_by_id`](Self::start_query_by_id).
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`start_query_by_id`](Self::start_query_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.start_query_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn start_query_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "query")?;
        self.start_query_by_id(&id).await
    }

    /// Starts the stopped or failed query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if no query has this UUID or it fails to start.
    pub async fn start_query_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.start_component(id, "query").await,
            "query",
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed query with this name.
    ///
    /// Queries in `Error` may still own subscriptions and processing tasks. This
    /// performs their normal cleanup and acknowledges the failure before
    /// reporting `Stopped`; it does not remove the query or discard its persisted
    /// state. A terminal construction failure stays in `Error` until the query is
    /// updated or removed. Stopping an already stopped query returns an error,
    /// unlike [`crate::queries::Query::stop`], which is idempotent.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`stop_query_by_id`](Self::stop_query_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.stop_query_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn stop_query_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, "query")?;
        self.stop_query_by_id(&id).await
    }

    /// Stops the running, starting or failed query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if no query has this UUID, it is already stopped, or it fails to
    /// stop.
    pub async fn stop_query_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime.stop_component(id, "query").await,
            "query",
            id,
            "stop",
        )
    }

    /// Changes the configuration of the query with this name.
    ///
    /// The registered query factory assesses the change and applies it in
    /// place, by restart or by replacement. The UUID and name are preserved. No
    /// reset flag or reconstruction strategy is inferred from a changed query.
    /// Rebootstrap plans are rejected unless the owner can establish
    /// snapshot/live and downstream-reset guarantees.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`update_query_by_id`](Self::update_query_by_id).
    pub async fn update_query_by_name(
        &self,
        name: &ComponentName,
        config: QueryConfig,
    ) -> Result<()> {
        let id = self.resolve_component_name(name, "query")?;
        self.update_query_by_id(&id, config).await
    }

    /// Changes the configuration of the query with this UUID.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidConfig`](crate::DrasiError::InvalidConfig) if
    ///   `config.id` names another UUID, or the factory refuses the change as
    ///   invalid; [`DrasiError::Validation`](crate::DrasiError::Validation) and
    ///   [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) when the
    ///   update reports those categories (for example an uninitialized
    ///   instance or an unsupported plan). The original cause is retained.
    /// * An [`OperationFailed`](crate::DrasiError::OperationFailed) error with
    ///   the cause for any other failure.
    pub async fn update_query_by_id(&self, id: &ComponentId, config: QueryConfig) -> Result<()> {
        self.state_guard.require_initialized()?;
        let assigned = id.clone();
        if config
            .id
            .as_ref()
            .is_some_and(|supplied| supplied != &assigned)
        {
            return Err(crate::DrasiError::invalid_config(
                "an update cannot change the component UUID",
            ));
        }
        let Err(error) = self
            .graph_runtime
            .update_query(id, config.with_assigned_id(assigned))
            .await
        else {
            return Ok(());
        };
        // Unsupported or invalid requests keep their category instead of
        // being reported as an operation failure.
        let request_error = error.chain().find_map(|cause| {
            match cause.downcast_ref::<crate::DrasiError>()?.classification() {
                crate::DrasiError::InvalidState { message } => {
                    Some(crate::DrasiError::invalid_state(message.clone()))
                }
                crate::DrasiError::InvalidConfig { message } => {
                    Some(crate::DrasiError::invalid_config(message.clone()))
                }
                crate::DrasiError::Validation { message } => {
                    Some(crate::DrasiError::validation(message.clone()))
                }
                _ => None,
            }
        });
        match request_error {
            Some(request_error) => Err(request_error.with_cause(error)),
            None => map_component_error(Err(error), "query", id, "update"),
        }
    }

    /// Lists every query with its current status.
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
    /// let queries = core.list_queries().await?;
    /// for component in queries {
    ///     println!("Query {}: {:?}", component.id, component.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn list_queries(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        self.inspection.list_queries().await
    }

    /// Returns the runtime information of the query with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`get_query_info_by_id`](Self::get_query_info_by_id).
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
    pub async fn get_query_info_by_name(&self, name: &ComponentName) -> Result<QueryRuntime> {
        let id = self.resolve_component_name(name, "query")?;
        self.get_query_info_by_id(&id).await
    }

    /// Returns the runtime information of the query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no query has
    /// this UUID.
    pub async fn get_query_info_by_id(&self, id: &ComponentId) -> Result<QueryRuntime> {
        self.inspection.get_query_info_by_id(id).await
    }

    /// Returns the current status of the query with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`get_query_status_by_id`](Self::get_query_status_by_id).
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
    pub async fn get_query_status_by_name(&self, name: &ComponentName) -> Result<ComponentStatus> {
        let id = self.resolve_component_name(name, "query")?;
        self.get_query_status_by_id(&id).await
    }

    /// Returns the current status of the query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no query has
    /// this UUID.
    pub async fn get_query_status_by_id(&self, id: &ComponentId) -> Result<ComponentStatus> {
        self.inspection.get_query_status_by_id(id).await
    }

    /// Returns the current result rows of the running query with this name.
    ///
    /// The rows are read from the query's snapshot as JSON values. See
    /// [`get_query_results_by_id`](Self::get_query_results_by_id).
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`get_query_results_by_id`](Self::get_query_results_by_id).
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
    pub async fn get_query_results_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<Vec<serde_json::Value>> {
        let id = self.resolve_component_name(name, "query")?;
        self.get_query_results_by_id(&id).await
    }

    /// Returns the current result rows of the running query with this UUID.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if the
    ///   instance is not initialized or the query is not `Running`.
    /// * An error if no query has this UUID or its snapshot cannot be read
    ///   (for example a bootstrap that does not finish within the query's
    ///   bootstrap timeout).
    pub async fn get_query_results_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<Vec<serde_json::Value>> {
        self.inspection.get_query_results_by_id(id).await
    }

    /// Subscribes to the results of the query with this name: a consistent
    /// snapshot followed by its changes.
    ///
    /// No reaction or worker is involved.
    ///
    /// Registers the live reader before capturing the snapshot, then delivers
    /// only changes after that snapshot's sequence. Apply `snapshot` first and
    /// then consume `stream`; reconnecting creates a fresh snapshot/stream pair.
    /// The query's configured delivery mode and capacity apply. Broadcast gaps
    /// replay from retained output, or return an error if history is gone.
    ///
    /// This is a connection-local reader, not a durable consumer checkpoint.
    /// Replacement, output reset and owner shutdown invalidate it. Dropping the
    /// stream unregisters it synchronously, even if it was never polled.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`subscribe_query_results_by_id`](Self::subscribe_query_results_by_id).
    pub async fn subscribe_query_results_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<QueryResultSubscription> {
        let id = self.resolve_component_name(name, "query")?;
        self.subscribe_query_results_by_id(&id).await
    }

    /// Subscribes to the results of the query with this UUID.
    ///
    /// See [`subscribe_query_results_by_name`](Self::subscribe_query_results_by_name).
    /// Errors while receiving arrive on the stream as
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) errors.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if no query has this UUID or it has no connected result outlet.
    pub async fn subscribe_query_results_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<QueryResultSubscription> {
        self.state_guard.require_initialized()?;
        let result = async {
            self.graph_runtime
                .query(id)
                .await?
                .subscribe_results()
                .await
        }
        .await;
        let (snapshot, stream) = map_component_error(result, "query", id, "subscribe")?;
        let id = id.clone();
        Ok(QueryResultSubscription {
            snapshot,
            stream: stream
                .map(move |result| map_component_error(result, "query", &id, "receive"))
                .boxed(),
        })
    }

    /// Returns the accepted configuration of the query with this name.
    ///
    /// This is the complete configuration, including fields such as `auto_start`
    /// and `joins`, unlike [`get_query_info_by_name`](Self::get_query_info_by_name),
    /// which returns runtime information.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`get_query_config_by_id`](Self::get_query_config_by_id).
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
    pub async fn get_query_config_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<crate::config::AssignedQueryConfig> {
        let id = self.resolve_component_name(name, "query")?;
        self.get_query_config_by_id(&id).await
    }

    /// Returns the accepted configuration of the query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no query has
    /// this UUID.
    pub async fn get_query_config_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<crate::config::AssignedQueryConfig> {
        self.inspection.get_query_config_by_id(id).await
    }

    /// Returns the retained lifecycle events of the query with this name.
    ///
    /// The stream yields the retained history in chronological order (oldest
    /// first) and then ends; it does not follow new events. Up to
    /// [`DEFAULT_MAX_EVENTS_PER_COMPONENT`](crate::observability::DEFAULT_MAX_EVENTS_PER_COMPONENT)
    /// recent events are retained per component.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`get_query_events_by_id`](Self::get_query_events_by_id).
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
    pub async fn get_query_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        let id = self.resolve_component_name(name, "query")?;
        self.get_query_events_by_id(&id).await
    }

    /// Returns the retained lifecycle events of the query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no query has
    /// this UUID.
    pub async fn get_query_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_query_events_by_id(id).await
    }

    /// Returns the retained lifecycle events of every query.
    ///
    /// The stream yields them sorted by timestamp (oldest first) and then ends.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.all_query_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn all_query_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.all_query_events().await
    }

    /// Subscribes to the captured logs of the query with this name.
    ///
    /// Returns the retained log history (oldest first) and a broadcast receiver
    /// for log messages emitted afterwards. A receiver that falls behind gets
    /// `RecvError::Lagged` and misses the overwritten messages.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`subscribe_query_logs_by_id`](Self::subscribe_query_logs_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let (history, mut receiver) = core.subscribe_query_logs_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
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
    pub async fn subscribe_query_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        let id = self.resolve_component_name(name, "query")?;
        self.subscribe_query_logs_by_id(&id).await
    }

    /// Subscribes to the captured logs of the query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no query has
    /// this UUID.
    pub async fn subscribe_query_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.inspection.subscribe_query_logs_by_id(id).await
    }

    /// Subscribes to the lifecycle events of the query with this name.
    ///
    /// Returns the retained event history (oldest first) and a broadcast
    /// receiver for events published afterwards, such as status changes to
    /// `Starting`, `Running`, `Error` or `Stopped`.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no query has this name, and otherwise the errors of
    /// [`subscribe_query_events_by_id`](Self::subscribe_query_events_by_id).
    pub async fn subscribe_query_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.resolve_component_name(name, "query")?;
        self.subscribe_query_events_by_id(&id).await
    }

    /// Subscribes to the lifecycle events of the query with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no query has
    /// this UUID.
    pub async fn subscribe_query_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.inspection.subscribe_query_events_by_id(id).await
    }
}

#[cfg(test)]
mod tests;
