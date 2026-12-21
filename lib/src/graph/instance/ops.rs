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
use crate::graph::{ComponentBatch, GraphInfo};
use crate::{ComponentId, DrasiError, DrasiLib, Result};

impl DrasiLib {
    /// Accepts one factory definition and returns a handle to the declared component.
    ///
    /// The definition is accepted into the desired configuration first and
    /// assigned its UUID; then the registered factory constructs it. The call
    /// returns once the component is declared in the graph, not when it is
    /// constructed or running.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized, the definition is
    /// refused (for example an unknown factory kind or a taken name), or the
    /// configuration store fails.
    pub(crate) async fn create_component(
        &self,
        definition: crate::management::ComponentDefinition,
    ) -> Result<crate::graph::ComponentHandle> {
        self.state_guard.require_initialized()?;
        let owner = self
            .management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?;
        let receipt = owner
            .accept_auto(crate::management::AuthoringOperation::Definitions(
                crate::management::ConfigurationRequest::adding([
                    crate::management::NewComponentDefinition::Component(definition),
                ]),
            ))
            .await?;
        let id = receipt
            .creation
            .as_ref()
            .and_then(|creation| creation.components.first())
            .ok_or_else(|| DrasiError::invalid_state("accepted component has no assignment"))?
            .id
            .clone();
        owner.wait_declared(&id).await?;
        self.component_by_id(&id)
    }

    /// Accepts a batch of factory declarations whose UUIDs the callback allocates.
    ///
    /// The callback prepares metadata and deferred factories only; already
    /// constructed component objects are rejected. The batch is process-local:
    /// for reconstructible definitions use
    /// [`create_managed_components`](Self::create_managed_components).
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized, the callback
    /// fails, or the batch is refused.
    pub async fn create_components(
        &self,
        construct: impl FnOnce(&mut crate::graph::ComponentIds) -> crate::graph::GraphResult<ComponentBatch>
            + Send
            + 'static,
    ) -> Result<crate::management::AcceptanceReceipt> {
        self.state_guard.require_initialized()?;
        self.management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?
            .accept_auto(crate::management::AuthoringOperation::Scoped(Box::new(
                construct,
            )))
            .await
            .map_err(Into::into)
    }

    /// Returns the control handle of the instance's graph.
    ///
    /// Use it for explicit port connections, lifecycle commands on selected
    /// components and inspection.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or the graph is no
    /// longer available.
    pub fn graph_control(&self) -> Result<crate::graph::GraphControl> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .public_control()
            .map_err(DrasiError::from)
    }

    /// Returns the catalogue of the snapshot and replay readers that source,
    /// query and continuous model outputs registered. Only tests read outputs
    /// directly (feature `test-support`): results leave a graph only through
    /// a reaction.
    ///
    /// # Errors
    ///
    /// The errors of [`graph_control`](Self::graph_control).
    #[cfg(any(test, feature = "test-support"))]
    pub fn output_catalogue(&self) -> Result<crate::graph::OutputCatalogue> {
        Ok(crate::graph::OutputCatalogue::new(self.graph_control()?))
    }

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
            .component_handle(id)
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

    /// Returns the inventory of the instance's graph and its host-known shared
    /// dependencies, read from one coherent publication.
    ///
    /// Private plugin internals are not inferred.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or the inventory
    /// cannot be read.
    pub async fn inspect_inventory(&self) -> Result<crate::graph::GraphInventory> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .inventory()
            .await
            .map_err(DrasiError::from)
    }

    /// Adds one component (an owned object or a factory declaration) and
    /// returns its handle once it is declared.
    ///
    /// The addition goes through the same acceptance path as
    /// [`add_components`](Self::add_components). A caller-chosen UUID requires
    /// [`RuntimeConfig::allow_external_component_ids`](crate::RuntimeConfig::allow_external_component_ids)
    /// in [`settings`](Self::settings).
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or the addition is
    /// refused (for example a taken name, an external UUID without opt-in, or
    /// an invalid connection).
    pub async fn add_component(
        &self,
        addition: crate::graph::ComponentAddition,
    ) -> Result<crate::graph::ComponentHandle> {
        let id = addition.definition.descriptor.id().clone();
        let mut definition = crate::management::DesiredInstance::default().topology;
        definition.components.push(addition.definition);
        definition.resources = addition.resources;
        self.add_components(ComponentBatch {
            definition,
            bindings: addition.bindings,
        })
        .await?;
        let owner = self
            .management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?;
        owner.wait_declared(&id).await?;
        self.component_by_id(&id)
    }

    /// Registers the query factory used by later query declarations.
    ///
    /// The factory is the query plugin's query factory. Once selected, the
    /// implementation cannot be replaced underneath existing queries.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`] after shutdown, or
    /// [`DrasiError::InvalidConfig`] if the factory does not support query
    /// authoring or would replace the implementation existing queries use.
    pub(crate) fn register_query_factory(
        &self,
        factory: std::sync::Arc<dyn crate::graph::ComponentFactory>,
    ) -> Result<()> {
        if self.is_shutdown.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DrasiError::invalid_state(
                "cannot register a query factory after shutdown",
            ));
        }
        self.graph_runtime
            .register_query_factory(factory)
            .map_err(|error| DrasiError::invalid_config(error.to_string()).with_cause(error))
    }

    /// Returns a builder for a query pipeline in the instance's graph.
    ///
    /// The builder uses the instance's state stores, default recovery
    /// policy, queue capacities and registered query factory.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`] if the instance is not initialized,
    /// or [`DrasiError::InvalidConfig`] if the builder cannot be created.
    pub fn pipeline(&self) -> Result<crate::graph::PipelineBuilder> {
        self.state_guard.require_initialized()?;
        crate::graph::PipelineBuilder::new(
            crate::graph::instance::components::INSTANCE_GRAPH_ID,
            std::sync::Arc::from(self.config.id.as_str()),
            self.middleware_registry.clone(),
            self.config.state_stores.clone(),
            self.config.global_priority_queue_capacity.unwrap_or(10_000),
        )
        .map(|builder| match self.graph_runtime.query_factory() {
            Some(factory) => builder.query_factory(factory),
            None => builder,
        })
        .map_err(|error| DrasiError::invalid_config(error.to_string()).with_cause(error))
    }
    pub(crate) async fn start_parallel_components(&self) -> anyhow::Result<()> {
        let runtime = &self.graph_runtime;
        let mut failures = Vec::new();
        if let Err(error) = runtime.start_queries().await {
            failures.push(error.context("queries"));
            return Err(crate::error::OperationFailures::new(
                "instance startup had failures",
                failures,
            )
            .into());
        }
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
    /// Returns an inspector over the instance's graph.
    ///
    /// # Errors
    ///
    /// The errors of [`graph_control`](Self::graph_control).
    pub fn inspect_graph(&self) -> Result<crate::graph::GraphInspector> {
        Ok(self.graph_control()?.inspector())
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

    /// Returns summary information about the instance's graph.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or its graph is not
    /// available.
    pub async fn graph_info(&self) -> Result<GraphInfo> {
        self.state_guard.require_initialized()?;
        Ok(self.instance_graph.get().await?.info())
    }

    /// Adds a batch of components and their connections to the instance's graph.
    ///
    /// The batch is accepted as a whole; failed declarations are retained and
    /// their construction and activation outcomes are reported on the
    /// components. The receipt means accepted, not ready. Already constructed
    /// objects are process-local and are not reconstructible from the stored
    /// configuration.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or the batch is
    /// refused (for example a taken name, an external UUID without opt-in, or
    /// an invalid connection).
    pub(crate) async fn add_components(
        &self,
        batch: ComponentBatch,
    ) -> Result<crate::management::AcceptanceReceipt> {
        self.state_guard.require_initialized()?;
        self.management
            .get()
            .ok_or_else(|| DrasiError::invalid_state("configuration owner is unavailable"))?
            .accept_auto(crate::management::AuthoringOperation::Provided(batch))
            .await
            .map_err(Into::into)
    }
}
