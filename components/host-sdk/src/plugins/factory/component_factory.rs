// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph ComponentFactory implementation of a plugin factory.
//!
//! A query factory's one kind takes the plugin's one configuration, bound in
//! one of two ways: to host-owned processing (`processing`), or as a declared
//! query (`QueryConfig`) to its graph resources, including the result
//! catalog, through its declared-query face
//! ([`PluginComponentFactory::bind_query_authoring`]). A declared query's
//! bound resources decide its `bootstrap` and `volatile` settings, and its
//! specification also carries its declaration
//! ([`drasi_lib::graph::QUERY_DECLARATION_FIELD`]), which the plugin never
//! receives. A specification's `processing` binding selects the binding.

use super::*;

#[async_trait]
impl ComponentFactory for PluginComponentFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        match self.query_authoring.get() {
            Some(query) => &query.descriptor,
            None => &self.descriptor,
        }
    }
    /// The plugin's published schema, with its details.
    fn configuration_json_schema(&self) -> serde_json::Value {
        PluginComponentFactory::configuration_schema(self)
    }
    /// The plugin's owned-state inventory, when its factory declares one.
    fn owned_state(&self) -> Option<&dyn drasi_lib::graph::OwnedStateInventory> {
        self.extensions
            .owned_state
            .is_some()
            .then_some(self as &dyn drasi_lib::graph::OwnedStateInventory)
    }
    fn query_authoring(&self) -> Option<&dyn drasi_lib::graph::QueryAuthoring> {
        self.query_authoring
            .get()
            .and_then(|query| query.face.query_authoring())
    }
    /// The plugin's own declaration, from its pure `declare`, for the
    /// configuration as resolved now (secrets as placeholders) and what the
    /// bound resources provide. The Host interprets none of the
    /// configuration; it checks the values against the plugin's schema first.
    fn declare(
        &self,
        request: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        if let Some(query) = self.declared_query(request.specification) {
            return query.declare(request);
        }
        let configuration = serde_json::Value::Object(
            request
                .configuration
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
        );
        self.validate_configuration(&configuration)
            .map_err(|error| drasi_contracts::ConfigurationRefusal::from_error(&error))?;
        let create = self.request(
            request.specification.descriptor.id().clone(),
            configuration,
            None,
            if self.metadata.capabilities.binds_inputs {
                request.inputs.to_vec()
            } else {
                Vec::new()
            },
        );
        self.declare_request(
            &create,
            &request.specification.descriptor,
            request.bound.clone(),
            request.unresolved,
        )
    }
    /// The plugin's four lists; a declared query's are the query plugin's.
    fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
        match self.query_authoring.get() {
            Some(query) => query.face.kind_capabilities(),
            None => self.metadata.kind_capabilities.clone(),
        }
    }
    fn port_formats(&self) -> Option<&PortFormatCatalogue> {
        self.port_formats.as_ref()
    }
    fn primary_ports(&self) -> PortPrimaries {
        self.metadata.capabilities.primary_ports.clone()
    }
    /// The plugin's own services, without the resources of a query
    /// factory's declared-query face.
    fn dependency_slots(&self) -> &BTreeMap<Arc<str>, ResourceRequirement> {
        &self.descriptor.dependencies
    }
    fn binds_inputs(&self) -> bool {
        self.metadata.capabilities.binds_inputs
    }
    /// The plugin's declaration of the namespace each output's records
    /// carry.
    fn record_namespace(
        &self,
        _specification: &ComponentSpecification,
        port: &PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        self.metadata
            .capabilities
            .record_namespaces
            .get(port)
            .copied()
    }
    fn query_read_ports(&self, _specification: &ComponentSpecification) -> Vec<PortId> {
        self.metadata.capabilities.output_queries.clone()
    }
    fn transactional_step(&self) -> bool {
        self.metadata.capabilities.transactional
    }
    /// The plugin's own specification: its stored configuration, references
    /// kept, run with `processing` bound. A query factory's declared queries
    /// are described through [`ComponentFactory::query_authoring`] instead.
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        self.specification(id, configuration)
    }
    fn record_schemas(&self) -> Vec<Arc<Schema>> {
        self.schemas.clone()
    }
    /// A stateful transformer rebuilds its own state from its inputs or
    /// provider when an update directive resets it.
    fn supports_state_reconstruction(&self) -> bool {
        if self
            .query_authoring
            .get()
            .is_some_and(|query| query.face.supports_state_reconstruction())
        {
            return true;
        }
        let capabilities = &self.metadata.capabilities;
        self.metadata.role == ComponentRole::Transformer
            && capabilities.indexed_processing
            && capabilities.durable_output
            && capabilities.durable_bootstrap.is_some()
            && capabilities.committed_input_progress.is_some()
    }
    fn plan_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<ComponentUpdatePlan> {
        if let Some(query) = self.declared_query(current) {
            anyhow::ensure!(
                self.declared_query(proposed).is_some(),
                "a query update cannot add a 'processing' binding"
            );
            return query.plan_update(current, proposed);
        }
        self.plan_with_inputs(current, proposed, &[], &[])
    }
    /// The plugin's planner, which sees the input bindings as it sees them
    /// for a factory that binds its own inputs. A declared query takes its
    /// inputs in its configuration, and a plugin without a planner cannot
    /// tell, so both leave the inputs to the graph.
    fn plan_input_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
        current_inputs: &[drasi_lib::graph::InputBinding],
        proposed_inputs: &[drasi_lib::graph::InputBinding],
    ) -> anyhow::Result<Option<ComponentUpdatePlan>> {
        if self.declared_query(current).is_some()
            || self.metadata.capabilities.update_modes.is_empty()
        {
            return Ok(None);
        }
        self.plan_with_inputs(current, proposed, current_inputs, proposed_inputs)
            .map(Some)
    }
    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        if let Some(query) = self.declared_query(specification) {
            let fields = &query.descriptor().configuration.fields;
            for name in specification.configuration.keys() {
                anyhow::ensure!(
                    fields.contains_key(name),
                    "{}",
                    if self.descriptor.configuration.fields.contains_key(name) {
                        format!(
                            "a declared query does not set '{name}'; its bound resources decide it"
                        )
                    } else {
                        format!("unknown query configuration field '{name}'")
                    }
                );
            }
            for (name, field) in fields {
                anyhow::ensure!(
                    !field.required || specification.configuration.contains_key(name),
                    "a declared query requires '{name}'"
                );
            }
            return query.validate(specification);
        }
        anyhow::ensure!(
            specification.implementation == self.metadata.implementation
                && specification.configuration_version == self.metadata.configuration_version
                && specification.role == self.metadata.role
                && specification.completion == self.metadata.completion,
            "factory implementation, version, role or completion mismatch"
        );
        // Every binding must name a declared service; required services must
        // be bound. Declared services combine freely: contradictory
        // declarations were refused when the plugin loaded.
        let services = &self.metadata.capabilities.services;
        for (name, resources) in &specification.dependencies {
            anyhow::ensure!(
                resources.len() <= 1
                    && match name.as_ref() {
                        "admission" => services.source_admission,
                        "source_progress" => services.source_progress,
                        "input_progress" => self.supports_input_progress(),
                        "delivery" => services.delivery_reaction.is_some(),
                        "output_snapshots" => services.output_snapshot_reads,
                        "identity" => services.activation_credentials || services.credentials,
                        "state" => services.component_state,
                        "processing" => self.metadata.capabilities.indexed_processing,
                        _ => false,
                    },
                "resource binding '{name}' names a service the factory does not declare"
            );
        }
        for (name, required) in [
            ("delivery", services.delivery_reaction.is_some()),
            ("processing", self.metadata.capabilities.indexed_processing),
        ] {
            anyhow::ensure!(
                !required
                    || specification
                        .dependencies
                        .get(name)
                        .is_some_and(|ids| ids.len() == 1),
                "factory requires one '{name}' resource"
            );
        }
        let port_overrides = match specification.configuration.get(PORT_FORMATS_KEY) {
            Some(ConfigurationValue::Literal(value)) => Some(value),
            Some(_) => anyhow::bail!("port format overrides must be literal configuration"),
            None => None,
        };
        anyhow::ensure!(
            specification.descriptor
                == self
                    .metadata
                    .for_port_overrides(port_overrides)?
                    .descriptor(specification.descriptor.id().clone())?,
            "specification descriptor mismatch"
        );
        if let Ok(configuration) = literal_configuration(specification) {
            self.validate_configuration(&configuration)?;
        }
        Ok(())
    }
    fn validate_scope(
        &self,
        graph_id: &str,
        specification: &ComponentSpecification,
        declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        match self.declared_query(specification) {
            Some(query) => query.validate_scope(graph_id, specification, declarations, resources),
            None => self.validate_resources(specification, declarations, resources),
        }
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        if let Some(query) = self.declared_query(&context.specification) {
            return query.create(context).await;
        }
        if context.telemetry().policy().distributed_tracing_required() && self.telemetry.is_none() {
            return Err(ComponentCreationError::terminal(
                drasi_lib::observability::TelemetryError::Unsupported(
                    "execution context transport",
                ),
            ));
        }
        self.validate(&context.specification)
            .map_err(ComponentCreationError::terminal)?;
        // The instance carries the declaration the graph checks: the plugin's
        // answer for this context and what its bound resources provide.
        let description = context
            .declare(self)
            .map_err(ComponentCreationError::terminal)?;
        // A factory that declares no managed updates is built afresh for a
        // recreation that keeps its data, such as a rebuild cascading to a
        // bridge that carries a new starting state (7.3, 4.6).
        let directive = context
            .update_directive()
            .filter(|directive| {
                directive.plan.data != drasi_lib::graph::ComponentUpdateData::Preserve
                    || !self.metadata.capabilities.update_modes.is_empty()
            })
            .map(update_directive);
        let bound = |name: &str| context.specification.dependencies.contains_key(name);
        let source_progress = if self.metadata.capabilities.services.source_progress {
            let store = if bound("source_progress") {
                context
                    .resources::<QueryIndexProviderResource>("source_progress")
                    .map_err(ComponentCreationError::terminal)?
                    .into_iter()
                    .next()
                    .map(|resource| resource.0.clone())
            } else {
                None
            };
            Some(Arc::new(
                QuerySourceProgress::port_view(
                    context.graph_id.clone(),
                    context.component_id.clone(),
                    store,
                )
                .map_err(ComponentCreationError::terminal)?,
            ))
        } else {
            None
        };
        let input_progress = if bound("input_progress") {
            context
                .resources::<QuerySourceProgressResource>("input_progress")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
                .map(|resource| resource.0.clone())
        } else {
            None
        };
        let admission = if bound("admission") {
            let channels = context
                .resources::<QosChannel>("admission")
                .map_err(ComponentCreationError::terminal)?;
            if let Some(channel) = channels.into_iter().next() {
                let admission = SourceAdmission::new(channel, self.metadata.ports[0].id().clone())
                    .await
                    .map_err(ComponentCreationError::terminal)?;
                if admission.component_id() != &context.component_id
                    || admission.identity().graph_id() != context.graph_id.as_ref()
                    || admission.identity().construction_scope() != context.instance_id.as_ref()
                {
                    return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                        "admission binding belongs to another component or construction scope"
                    )));
                }
                Some(admission)
            } else {
                None
            }
        } else {
            None
        };
        let configuration = serde_json::Value::Object(
            context
                .configuration()
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
        );
        let output_snapshots = if bound("output_snapshots") {
            context
                .resources::<crate::plugins::PluginOutputSnapshotsResource>("output_snapshots")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
                .map(|resource| crate::plugins::OutputSnapshotsService {
                    resource,
                    catalogue: context.output_catalogue().clone(),
                })
        } else {
            None
        };
        let identity = if bound("identity") {
            context
                .resources::<crate::plugins::IdentityResource>("identity")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
        } else {
            None
        };
        let processing = if self.metadata.capabilities.indexed_processing {
            let resource = context
                .resources::<crate::plugins::PluginProcessingResource>("processing")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
                .ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "missing indexed processing resource"
                    ))
                })?;
            Some(
                self.processing_binding(
                    &context.component_id,
                    &Scope {
                        instance_id: context.instance_id.to_string(),
                        graph_id: context.graph_id.to_string(),
                        generation: context.generation.0,
                    },
                    &resource,
                    ProcessingCreation {
                        replacement: context.is_replacement() && directive.is_none(),
                        ..Default::default()
                    },
                )
                .map_err(ComponentCreationError::terminal)?,
            )
        } else {
            None
        };
        let scope = Scope {
            instance_id: context.instance_id.to_string(),
            graph_id: context.graph_id.to_string(),
            generation: context.generation.0,
        };
        // A coordination-capable source with a provider on its bootstrap input
        // coordinates its consumers' bootstrap itself: it creates its
        // library's coordinator from its own progress owners, so the paired
        // provider node shares the live engine.
        let running = context.output_catalogue().clone();
        // Only a source that declares coordination creates its coordinator;
        // the graph refuses any provider on its bootstrap input that is not
        // paired through the same protocol when coordination is required.
        let source_bootstrap = if description.relations.coordination.is_some()
            && !context.bootstrap_producers().is_empty()
        {
            let owners = source_progress
                .as_ref()
                .map(|owner| crate::plugins::PluginSourceBootstrapProgress::Single(owner.clone()));
            owners
                .map(|owners| {
                    // The coordinator receives pushed activation
                    // credentials only; on-demand credentials stay with
                    // the source.
                    let coordinator = self.create_source_bootstrap(
                        context.component_id.clone(),
                        configuration.clone(),
                        scope.clone(),
                        owners,
                        identity
                            .clone()
                            .filter(|_| self.metadata.capabilities.services.activation_credentials),
                    )?;
                    let declared = description
                        .relations
                        .coordination
                        .as_ref()
                        .map(|coordination| &coordination.protocol);
                    anyhow::ensure!(
                        declared == Some(coordinator.protocol()),
                        "source coordinator implements {} but the source declares {:?}",
                        coordinator.protocol(),
                        declared
                    );
                    Ok(coordinator)
                })
                .transpose()
                .map_err(ComponentCreationError::terminal)?
        } else {
            None
        };
        let mut request = self.request(
            context.component_id.clone(),
            configuration,
            Some(scope),
            if self.metadata.capabilities.binds_inputs {
                context.input_bindings().to_vec()
            } else {
                Vec::new()
            },
        );
        request.update_directive = directive;
        let state = if bound("state") {
            let provider = context
                .resources::<drasi_lib::graph::QueryIndexProviderResource>("state")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
                .ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "missing component state storage"
                    ))
                })?;
            Some(
                drasi_lib::graph::ComponentState::open(
                    provider.0.as_ref(),
                    context.graph_id.as_ref(),
                    &context.component_id,
                )
                .await
                .map_err(ComponentCreationError::retryable)?,
            )
        } else {
            None
        };
        let bindings = Bindings {
            admission,
            source_progress,
            output_snapshots,
            input_progress,
            identity,
            processing,
            source_bootstrap: source_bootstrap
                .map(|coordinator| (coordinator, true, Some(running))),
            delivery_reaction: false,
            state,
        };
        if self.delivery_reaction_mode().is_some() {
            let resource = context
                .resources::<drasi_lib::graph::DeliveryReactionResource>("delivery")
                .map_err(ComponentCreationError::terminal)?
                .pop()
                .ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "missing delivery reaction delivery resource"
                    ))
                })?;
            let proxy = self
                .create_delivery_reaction_request(
                    request,
                    bindings,
                    resource.provider.clone(),
                    resource.options.clone(),
                )
                .await
                .map_err(ComponentCreationError::terminal)?;
            return Ok(ConstructedComponent::reaction(Box::new(
                proxy
                    .with_description(description)
                    .map_err(ComponentCreationError::terminal)?,
            )));
        }
        let proxy = self.construct(request, bindings).map_err(|error| {
            if error
                .downcast_ref::<drasi_plugin_sdk::__host::transport::Failure>()
                .is_some_and(|failure| {
                    crate::plugins::proxy::plugin_failure_disposition(failure)
                        == FailureDisposition::Retryable
                })
            {
                ComponentCreationError::retryable(error)
            } else {
                ComponentCreationError::terminal(error)
            }
        })?;
        let mut proxy = proxy;
        if self
            .metadata
            .capabilities
            .committed_input_progress
            .is_some()
        {
            proxy
                .prepare_processing()
                .await
                .map_err(ComponentCreationError::terminal)?;
        }
        let proxy = proxy.with_description(description);
        Ok(match self.metadata.role {
            ComponentRole::Source => ConstructedComponent::source(Box::new(proxy)),
            ComponentRole::Transformer => ConstructedComponent::transformer(Box::new(proxy)),
            ComponentRole::Reaction => ConstructedComponent::reaction(Box::new(proxy)),
            ComponentRole::Service => ConstructedComponent::service(Box::new(proxy)),
            ComponentRole::BootstrapProvider => {
                return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                    "bootstrap provider components are not supported by the plugin ABI"
                )))
            }
        })
    }
}

impl PluginComponentFactory {
    /// The plugin's plan of a change from `current` to `proposed`, with the
    /// component's input bindings before and after.
    fn plan_with_inputs(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
        current_inputs: &[drasi_lib::graph::InputBinding],
        proposed_inputs: &[drasi_lib::graph::InputBinding],
    ) -> anyhow::Result<ComponentUpdatePlan> {
        self.validate(proposed)?;
        anyhow::ensure!(
            !self.metadata.capabilities.binds_inputs,
            "update planning requires the factory's actual input bindings"
        );
        anyhow::ensure!(
            current.descriptor == proposed.descriptor
                && current.role == proposed.role
                && current.completion == proposed.completion
                && current.dependencies == proposed.dependencies,
            "configuration updates cannot change ports, role or resource bindings"
        );
        // References are compared, not resolved (see `assessment`).
        let (current_configuration, proposed_configuration) =
            super::assessment::assessment_configurations(
                &self.metadata.configuration,
                &current.configuration,
                &proposed.configuration,
            )?;
        let request = |specification: &ComponentSpecification,
                       configuration: serde_json::Value,
                       inputs: &[drasi_lib::graph::InputBinding]|
         -> anyhow::Result<CreateRequest> {
            Ok(CreateRequest {
                id: specification.descriptor.id().clone(),
                implementation: specification.implementation.clone(),
                configuration_version: specification.configuration_version,
                configuration,
                scope: None,
                inputs: inputs.to_vec(),
                activation_credentials_bound: false,
                update_directive: None,
            })
        };
        self.plan_update_request(&wire::UpdateRequest {
            current: request(current, current_configuration, current_inputs)?,
            proposed: request(proposed, proposed_configuration, proposed_inputs)?,
        })
    }
}
