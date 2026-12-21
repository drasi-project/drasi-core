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

//! Continuous model operations of [`DrasiLib`] in DrasiLib's query form:
//! declaring, updating and reading the configuration of continuous models
//! of every kind, Continuous Queries included.
//! `ComponentName` selectors are exact current names, including UUID-shaped names.
//! Use the paired `_by_id` methods for explicit [`crate::config::ComponentId`]
//! selection.

#[cfg(test)]
use crate::config::AssignedContinuousModelConfig;
use crate::config::{ComponentId, ContinuousModelConfig, ContinuousModelEntry};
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
    /// # use drasi_lib::{builder::QueryConfigBuilder, DrasiLib};
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// core.add_continuous_model_config(
    ///     QueryConfigBuilder::cypher(drasi_lib::ComponentName::try_new("new-query")?)
    ///         .query("MATCH (n) RETURN n")
    ///         .with_input_by_name(drasi_lib::ComponentName::try_new("source1")?)
    ///         .auto_start(true)
    ///         .build()
    /// ).await?;
    /// # Ok(())
    /// # }
    /// ```
    #[doc(hidden)]
    pub async fn add_continuous_model_config(
        &self,
        config: impl Into<ContinuousModelConfig>,
    ) -> Result<()> {
        self.state_guard.require_initialized()?;
        self.add_continuous_model_with_handle(config)
            .await
            .map(|_| ())
    }

    /// Declares a Continuous Query of the query form and returns its handle:
    /// the route the query form's tests take, which admits an input whose
    /// producer is not there yet and binds it when one appears.
    pub(crate) async fn declare_query(
        &self,
        query: crate::config::QueryConfig,
    ) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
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
    /// [`start_component`](Self::start_component)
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
            ContinuousModelConfig::Query(query) => self.declare_query(query).await,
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
    pub(crate) async fn update_continuous_model_by_id(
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
    #[cfg(test)]
    pub(crate) async fn get_continuous_model_config_by_name(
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
    #[cfg(test)]
    pub(crate) async fn get_continuous_model_config_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<AssignedContinuousModelConfig> {
        if let Some(query) = self.inspection.query_config_by_id(id).await? {
            return Ok(AssignedContinuousModelConfig::Query(query));
        }
        let name = self
            .inspection
            .get_continuous_model_info_by_id(id)
            .await?
            .name;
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
}

#[cfg(test)]
mod tests;
