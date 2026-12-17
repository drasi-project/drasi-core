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

//! Continuous model operations of [`DrasiLib`]: declaring, updating,
//! removing, starting, stopping and inspecting continuous models of every
//! kind, Continuous Queries included.
//! `ComponentName` selectors are exact current names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

use futures::stream::Stream;

use crate::component_events::{ComponentEvent, ComponentStatus};
use crate::config::{
    AssignedContinuousModelConfig, ComponentId, ContinuousModelConfig, ContinuousModelEntry,
    ContinuousModelRuntime,
};
use crate::error::Result;
use crate::lib_core::component_ops::map_component_error;
use crate::lib_core::DrasiLib;
use crate::ComponentName;

/// The collection every continuous model belongs to.
const CONTINUOUS_MODEL: &str = "continuousModel";

impl DrasiLib {
    /// Declares a continuous model in the instance.
    ///
    /// Success confirms the declaration. Validation, construction and
    /// activation run afterwards; their failures remain on the component's
    /// node. Use [`add_continuous_model_with_handle`](Self::add_continuous_model_with_handle)
    /// to await those outcomes. A Continuous Query in DrasiLib's query form
    /// needs a registered query factory
    /// ([`DrasiLibBuilder::with_query_factory`](crate::DrasiLibBuilder::with_query_factory)
    /// or [`register_query_factory`](Self::register_query_factory)); a
    /// definition entry needs its kind's registered factory.
    ///
    /// # Errors
    ///
    /// The errors of [`add_continuous_model_with_handle`](Self::add_continuous_model_with_handle).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::{DrasiLib, Query};
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.add_continuous_model(
    ///     Query::cypher(drasi_lib::ComponentName::try_new("new-query")?)
    ///         .query("MATCH (n) RETURN n")
    ///         .with_input_by_name(drasi_lib::ComponentName::try_new("source1")?)
    ///         .auto_start(true)
    ///         .build()
    /// ).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn add_continuous_model(
        &self,
        config: impl Into<ContinuousModelConfig>,
    ) -> Result<()> {
        self.state_guard.require_initialized()?;
        self.add_continuous_model_with_handle(config)
            .await
            .map(|_| ())
    }

    /// Declares a continuous model and returns its generation-bound
    /// component handle.
    ///
    /// The original configuration is retained even when construction fails.
    /// A missing input is a visible dependency wait. Supplying it resumes the
    /// existing declaration without re-adding the continuous model.
    /// Await `wait_created()` for validation and construction, or
    /// `wait_started()` for activation. Auto-start is requested only when the
    /// instance is running. For a Continuous Query, `wait_started()` includes
    /// its bootstrap and actual `Running` readiness, while
    /// [`start_continuous_model_by_id`](Self::start_continuous_model_by_id)
    /// completes when it is ready for subscribers.
    /// The handle also exposes restricted `control()` notifications and
    /// `set_control_handler()` for receiving them independently of its data.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if the
    ///   instance is not initialized.
    /// * [`DrasiError::Validation`](crate::DrasiError::Validation) if a
    ///   Continuous Query's declaration itself is invalid (for example a
    ///   bootstrap provider with bootstrap disabled).
    /// * An [`OperationFailed`](crate::DrasiError::OperationFailed) error with
    ///   the cause if the continuous model cannot be added, for example when
    ///   its factory is not registered or the name is taken. A graph
    ///   rejection keeps its [`GraphError`](crate::graph::GraphError),
    ///   including the rejected addition's recovery handle.
    pub async fn add_continuous_model_with_handle(
        &self,
        config: impl Into<ContinuousModelConfig>,
    ) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
        match config.into() {
            ContinuousModelConfig::Query(query) => {
                query.validate_declarations().map_err(|error| {
                    crate::error::DrasiError::validation(error.to_string()).with_cause(error)
                })?;
                let name = query.name.clone();
                self.graph_runtime
                    .add_declared_query(query)
                    .await
                    .and_then(|handle| self.graph_runtime.public_handle(handle))
                    .map_err(|error| {
                        crate::DrasiError::operation_failed(
                            CONTINUOUS_MODEL,
                            crate::error::OperationSubject::Name(name),
                            "add",
                            drasi_contracts::ErrorChain(&error).to_string(),
                        )
                        .with_cause(error)
                    })
            }
            ContinuousModelConfig::Entry(ContinuousModelEntry { name, entry }) => self
                .create_component(crate::management::ComponentDefinition {
                    section: drasi_contracts::definition::RoleSection::ContinuousModels,
                    name: name.clone(),
                    entry,
                })
                .await
                .map_err(|error| {
                    let reason = error.to_string();
                    crate::DrasiError::operation_failed(
                        CONTINUOUS_MODEL,
                        crate::error::OperationSubject::Name(name),
                        "add",
                        reason,
                    )
                    .with_cause(error)
                }),
        }
    }

    /// Removes the continuous model with this name, stopping it first if it
    /// runs.
    ///
    /// Its stored state is always erased. A continuous model that reactions
    /// or other components depend on is refused.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`remove_continuous_model_by_id`](Self::remove_continuous_model_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.remove_continuous_model_by_name(&drasi_lib::ComponentName::try_new("old-query")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn remove_continuous_model_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.remove_continuous_model_by_id(&id).await
    }

    /// Removes the continuous model with this UUID, stopping it first if it
    /// runs.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if other components depend on it or the removal fails.
    pub async fn remove_continuous_model_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime
                .remove_component(id, CONTINUOUS_MODEL)
                .await,
            CONTINUOUS_MODEL,
            id,
            "remove",
        )
    }

    /// Starts the stopped or failed continuous model with this name.
    ///
    /// Starting connects it to its inputs and bootstraps it when needed.
    /// See [`start_continuous_model_by_id`](Self::start_continuous_model_by_id).
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`start_continuous_model_by_id`](Self::start_continuous_model_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.start_continuous_model_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn start_continuous_model_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.start_continuous_model_by_id(&id).await
    }

    /// Starts the stopped or failed continuous model with this UUID. A
    /// Continuous Query starts together with its own helpers.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if it fails to start.
    pub async fn start_continuous_model_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime
                .start_component(id, CONTINUOUS_MODEL)
                .await,
            CONTINUOUS_MODEL,
            id,
            "start",
        )
    }

    /// Stops the running, starting or failed continuous model with this name.
    ///
    /// A continuous model in `Error` may still own subscriptions and
    /// processing tasks. This performs their normal cleanup and acknowledges
    /// the failure before reporting `Stopped`; it does not remove the
    /// continuous model or discard its persisted state. A terminal
    /// construction failure stays in `Error` until the continuous model is
    /// updated or removed. Stopping an already stopped continuous model
    /// returns an error, unlike [`crate::queries::Query::stop`], which is
    /// idempotent.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`stop_continuous_model_by_id`](Self::stop_continuous_model_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.stop_continuous_model_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn stop_continuous_model_by_name(&self, name: &ComponentName) -> Result<()> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.stop_continuous_model_by_id(&id).await
    }

    /// Stops the running, starting or failed continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized,
    /// [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this UUID, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error with the
    /// cause if it is already stopped or it fails to stop.
    pub async fn stop_continuous_model_by_id(&self, id: &ComponentId) -> Result<()> {
        self.state_guard.require_initialized()?;
        map_component_error(
            self.graph_runtime
                .stop_component(id, CONTINUOUS_MODEL)
                .await,
            CONTINUOUS_MODEL,
            id,
            "stop",
        )
    }

    /// Changes the configuration of the continuous model with this name.
    ///
    /// The registered factory assesses the change and applies it in place,
    /// by restart or by replacement. The UUID is preserved. A Continuous
    /// Query declared in the query form is updated with the query form; any
    /// other continuous model with its definition entry, which may also
    /// rename it. No reset flag or reconstruction strategy is inferred from a
    /// changed configuration. Rebootstrap plans are rejected unless the owner
    /// can establish snapshot/live and downstream-reset guarantees.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`update_continuous_model_by_id`](Self::update_continuous_model_by_id).
    pub async fn update_continuous_model_by_name(
        &self,
        name: &ComponentName,
        config: impl Into<ContinuousModelConfig>,
    ) -> Result<()> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.update_continuous_model_by_id(&id, config).await
    }

    /// Changes the configuration of the continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// * [`DrasiError::InvalidConfig`](crate::DrasiError::InvalidConfig) if
    ///   the configuration names another UUID, or the factory refuses the
    ///   change as invalid; [`DrasiError::Validation`](crate::DrasiError::Validation)
    ///   and [`DrasiError::InvalidState`](crate::DrasiError::InvalidState)
    ///   when the update reports those categories (for example an
    ///   uninitialized instance or an unsupported plan). The original cause
    ///   is retained.
    /// * [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    ///   if no continuous model has this UUID.
    /// * An [`OperationFailed`](crate::DrasiError::OperationFailed) error with
    ///   the cause for any other failure.
    pub async fn update_continuous_model_by_id(
        &self,
        id: &ComponentId,
        config: impl Into<ContinuousModelConfig>,
    ) -> Result<()> {
        self.state_guard.require_initialized()?;
        let assigned = id.clone();
        match config.into() {
            ContinuousModelConfig::Query(config) => {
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
                    None => map_component_error(Err(error), CONTINUOUS_MODEL, id, "update"),
                }
            }
            ContinuousModelConfig::Entry(ContinuousModelEntry { name, mut entry }) => {
                if entry
                    .id
                    .as_ref()
                    .is_some_and(|supplied| supplied != &assigned)
                {
                    return Err(crate::DrasiError::invalid_config(
                        "an update cannot change the component UUID",
                    ));
                }
                // The component must be a continuous model of this instance.
                self.inspection
                    .get_continuous_model_status_by_id(id)
                    .await?;
                entry.id = Some(assigned);
                let mut definition = crate::definition::GraphDefinition::new();
                definition.continuous_models.insert(name.to_string(), entry);
                self.apply_definition(
                    &definition,
                    crate::management::ApplyOptions {
                        mode: crate::management::ApplyMode::Merge,
                        ..Default::default()
                    },
                )
                .await
                .map(|_| ())
            }
        }
    }

    /// Lists every continuous model, Continuous Queries included, with its
    /// current status.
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
    /// for component in core.list_continuous_models().await? {
    ///     println!("Continuous model {}: {:?}", component.id, component.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn list_continuous_models(&self) -> Result<Vec<crate::config::ComponentListEntry>> {
        self.inspection.list_continuous_models().await
    }

    /// Returns the runtime information of the continuous model with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`get_continuous_model_info_by_id`](Self::get_continuous_model_info_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let info = core.get_continuous_model_info_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// println!("Kind: {}", info.kind.as_deref().unwrap_or("none"));
    /// println!("Status: {:?}", info.status);
    /// println!("Inputs: {:?}", info.inputs);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_continuous_model_info_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<ContinuousModelRuntime> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.get_continuous_model_info_by_id(&id).await
    }

    /// Returns the runtime information of the continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID.
    pub async fn get_continuous_model_info_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<ContinuousModelRuntime> {
        self.inspection.get_continuous_model_info_by_id(id).await
    }

    /// Returns the current status of the continuous model with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`get_continuous_model_status_by_id`](Self::get_continuous_model_status_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let status = core.get_continuous_model_status_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// println!("Status: {:?}", status);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_continuous_model_status_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<ComponentStatus> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.get_continuous_model_status_by_id(&id).await
    }

    /// Returns the current status of the continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID.
    pub async fn get_continuous_model_status_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<ComponentStatus> {
        self.inspection.get_continuous_model_status_by_id(id).await
    }

    /// Returns the accepted configuration of the continuous model with this
    /// name.
    ///
    /// A Continuous Query declared in DrasiLib's query form reports that
    /// form, with every field such as `auto_start` and `joins`; any other
    /// continuous model reports the entry a definition writes for it.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`get_continuous_model_config_by_id`](Self::get_continuous_model_config_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let config = core.get_continuous_model_config_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// if let Some(query) = config.query() {
    ///     println!("Auto-start: {}", query.auto_start);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_continuous_model_config_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<AssignedContinuousModelConfig> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.get_continuous_model_config_by_id(&id).await
    }

    /// Returns the accepted configuration of the continuous model with this
    /// UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID, and
    /// [`DrasiError::InvalidConfig`](crate::DrasiError::InvalidConfig) when a
    /// continuous model other than a query-form Continuous Query has no
    /// definition entry, such as an object the program supplied.
    pub async fn get_continuous_model_config_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<AssignedContinuousModelConfig> {
        if let Some(query) = self.inspection.query_config_by_id(id).await? {
            return Ok(AssignedContinuousModelConfig::Query(query));
        }
        let name = self.get_continuous_model_info_by_id(id).await?.name;
        let entry = match self.export_component(id)? {
            crate::definition::ComponentExport::Entry(entry) => entry,
            crate::definition::ComponentExport::NoEntry(reason) => {
                return Err(crate::DrasiError::invalid_config(reason));
            }
        };
        Ok(AssignedContinuousModelConfig::Entry {
            id: id.clone(),
            name,
            entry,
        })
    }

    /// Returns the retained lifecycle events of the continuous model with
    /// this name.
    ///
    /// The stream yields the retained history in chronological order (oldest
    /// first) and then ends; it does not follow new events. Up to
    /// [`DEFAULT_MAX_EVENTS_PER_COMPONENT`](crate::observability::DEFAULT_MAX_EVENTS_PER_COMPONENT)
    /// recent events are retained per component.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`get_continuous_model_events_by_id`](Self::get_continuous_model_events_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.get_continuous_model_events_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
    /// while let Some(event) = events.next().await {
    ///     println!("Event: {:?} - {:?}", event.status, event.message);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_continuous_model_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.get_continuous_model_events_by_id(&id).await
    }

    /// Returns the retained lifecycle events of the continuous model with
    /// this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID.
    pub async fn get_continuous_model_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.get_continuous_model_events_by_id(id).await
    }

    /// Returns the retained lifecycle events of every continuous model.
    ///
    /// The stream yields them sorted by timestamp (oldest first) and then ends.
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # use futures::StreamExt;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut events = core.all_continuous_model_events().await?;
    /// while let Some(event) = events.next().await {
    ///     println!("{}: {:?}", event.component_id, event.status);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn all_continuous_model_events(&self) -> Result<impl Stream<Item = ComponentEvent>> {
        self.inspection.all_continuous_model_events().await
    }

    /// Subscribes to the captured logs of the continuous model with this name.
    ///
    /// Returns the retained log history (oldest first) and a broadcast receiver
    /// for log messages emitted afterwards. A receiver that falls behind gets
    /// `RecvError::Lagged` and misses the overwritten messages.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`subscribe_continuous_model_logs_by_id`](Self::subscribe_continuous_model_logs_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let (history, mut receiver) = core.subscribe_continuous_model_logs_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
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
    pub async fn subscribe_continuous_model_logs_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.subscribe_continuous_model_logs_by_id(&id).await
    }

    /// Subscribes to the captured logs of the continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID.
    pub async fn subscribe_continuous_model_logs_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<crate::observability::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::observability::LogMessage>,
    )> {
        self.inspection
            .subscribe_continuous_model_logs_by_id(id)
            .await
    }

    /// Subscribes to the lifecycle events of the continuous model with this
    /// name.
    ///
    /// Returns the retained event history (oldest first) and a broadcast
    /// receiver for events published afterwards, such as status changes to
    /// `Starting`, `Running`, `Error` or `Stopped`.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`subscribe_continuous_model_events_by_id`](Self::subscribe_continuous_model_events_by_id).
    pub async fn subscribe_continuous_model_events_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let id = self.resolve_component_name(name, CONTINUOUS_MODEL)?;
        self.subscribe_continuous_model_events_by_id(&id).await
    }

    /// Subscribes to the lifecycle events of the continuous model with this
    /// UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID.
    pub async fn subscribe_continuous_model_events_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        self.inspection
            .subscribe_continuous_model_events_by_id(id)
            .await
    }
}

#[cfg(test)]
mod tests;
