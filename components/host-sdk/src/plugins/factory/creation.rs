// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Creation of components, delivery reactions and processing components from the factory.

use super::*;

impl PluginComponentFactory {
    /// A Host-owned delivery reaction; `inputs` are its declared incoming edges.
    pub async fn create_delivery_reaction(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        provider: Arc<dyn drasi_core::graph::StateStore>,
        options: DeliveryOptions,
        inputs: Vec<InputBinding>,
    ) -> anyhow::Result<crate::plugins::PluginDeliveryReactionProxy> {
        self.create_delivery_reaction_request(
            self.request(id, configuration, Some(scope), inputs),
            Bindings::default(),
            provider,
            options,
        )
        .await
    }

    /// A Host-owned delivery reaction, constructed with every other service bound to it.
    pub(super) async fn create_delivery_reaction_request(
        &self,
        request: CreateRequest,
        mut bindings: Bindings,
        provider: Arc<dyn drasi_core::graph::StateStore>,
        options: DeliveryOptions,
    ) -> anyhow::Result<crate::plugins::PluginDeliveryReactionProxy> {
        let scope = request
            .scope
            .clone()
            .ok_or_else(|| anyhow::anyhow!("delivery reaction requires its construction scope"))?;
        let mode = self
            .delivery_reaction_mode()
            .ok_or_else(|| anyhow::anyhow!("factory has no delivery-reaction service"))?;
        let extension = self
            .extensions
            .delivery_reaction
            .context("declared delivery-reaction extension")?;
        bindings.delivery_reaction = true;
        let component = self.construct(request, bindings)?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let response = unsafe {
            drasi_plugin_sdk::__host::transport::take_reply(extension
                .inspect
                .context("plugin callback table lacks an entry it was validated to have")?(
                component.inner.state(),
            ))?
        };
        let actual: drasi_plugin_sdk::__host::delivery_reaction::FactoryDeliveryReaction =
            wire::decode(&response)?;
        anyhow::ensure!(
            actual.mode == Some(mode),
            "delivery reaction changed its declared mode"
        );
        crate::plugins::PluginDeliveryReactionProxy::new(
            component,
            extension,
            mode,
            scope,
            provider,
            options,
            self.schemas.clone(),
        )
        .await
    }

    /// Convenience for configuration-only construction outside topology import.
    /// The returned object still has the real graph interfaces/lifecycle hooks.
    pub fn create_component(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
    ) -> anyhow::Result<PluginComponentProxy> {
        self.construct(
            self.request(id, configuration, None, Vec::new()),
            Bindings::default(),
        )
    }

    /// Construct with any combination of the Host services this factory
    /// declares, delivered to the plugin together, and the component's
    /// declared incoming edges (`inputs`). Processing requires a `scope`.
    pub fn create_component_with_services(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Option<Scope>,
        services: PluginServices,
        inputs: Vec<InputBinding>,
    ) -> anyhow::Result<PluginComponentProxy> {
        let processing = services
            .processing
            .map(|resource| {
                let scope = scope
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("processing requires a construction scope"))?;
                self.processing_binding(&id, scope, &resource, ProcessingCreation::default())
            })
            .transpose()?;
        self.construct(
            self.request(id, configuration, scope, inputs),
            Bindings {
                admission: services.admission,
                source_progress: services.source_progress,
                output_snapshots: services.output_snapshots,
                input_progress: services.input_progress,
                identity: services.identity,
                processing,
                source_bootstrap: services
                    .source_bootstrap
                    .map(|coordinator| (coordinator, false, None)),
                delivery_reaction: false,
                state: services.state,
                claims: drasi_lib::graph::BoundClaims::new(),
            },
        )
    }

    /// Construct a continuous model with the actual graph-owned state store.
    /// Index resources are acquired on start and retained through cleanup.
    pub fn create_component_with_processing(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        provider: Arc<dyn drasi_core::graph::StateStore>,
    ) -> anyhow::Result<PluginComponentProxy> {
        self.create_component_with_processing_resource(
            id,
            configuration,
            scope,
            &crate::plugins::PluginProcessingResource::new(provider),
            None,
        )
    }

    /// Construct with the same processing resource used by graph factory
    /// wiring (its publication mode and any scheduled-processing physical
    /// clock), and optionally the committed input-progress `owner`.
    pub fn create_component_with_processing_resource(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        resource: &crate::plugins::PluginProcessingResource,
        owner: Option<Arc<QuerySourceProgress>>,
    ) -> anyhow::Result<PluginComponentProxy> {
        self.create_processing_component(
            id,
            configuration,
            scope,
            resource,
            ProcessingCreation {
                owner,
                ..Default::default()
            },
        )
    }

    pub(super) fn processing_binding(
        &self,
        id: &ComponentId,
        scope: &Scope,
        resource: &crate::plugins::PluginProcessingResource,
        creation: ProcessingCreation,
    ) -> anyhow::Result<crate::plugins::processing::ProcessingBinding> {
        crate::plugins::processing::ProcessingBinding::new(
            resource.provider().clone(),
            scope.graph_id.clone(),
            id.clone(),
        )
        .with_volatile_processing(self.metadata.capabilities.volatile_processing)
        .with_replacement(creation.replacement)
        .with_publication(
            resource.publication(),
            self.metadata.capabilities.non_atomic_publication,
        )?
        .with_committed_input_progress_owner(
            self.metadata.capabilities.committed_input_progress.clone(),
            creation.owner,
        )?
        .with_durable_output(
            self.metadata.capabilities.durable_output,
            self.codec.clone(),
        )?
        .with_scheduling(
            self.metadata.capabilities.scheduled_processing,
            resource.scheduling_clock(),
        )
    }

    pub(in crate::plugins) fn create_processing_component(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        resource: &crate::plugins::PluginProcessingResource,
        mut creation: ProcessingCreation,
    ) -> anyhow::Result<PluginComponentProxy> {
        let directive = creation.update_directive.take();
        let processing = self.processing_binding(&id, &scope, resource, creation)?;
        let mut request = self.request(id, configuration, Some(scope), Vec::new());
        request.update_directive = directive;
        self.construct(
            request,
            Bindings {
                processing: Some(processing),
                ..Default::default()
            },
        )
    }

    /// Construct a component that binds its incoming edges, as the graph does
    /// from its declared topology. `inputs` are the actual producer outputs and
    /// streams feeding the component; a factory that does not bind inputs
    /// rejects them.
    pub fn create_component_with_inputs(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        inputs: Vec<InputBinding>,
    ) -> anyhow::Result<PluginComponentProxy> {
        self.construct(
            self.request(id, configuration, None, inputs),
            Bindings::default(),
        )
    }

    /// Original construction recipe, stored as given: literals and unresolved
    /// references, validated against the plugin's schema. A reference in the
    /// `ports` format selection is refused. The graph retains this for pending
    /// and failed construction. Live configuration is read from the component,
    /// not from a second mutable configuration registry.
    pub fn specification(
        &self,
        id: ComponentId,
        configuration: impl Into<ConfigurationValue>,
    ) -> anyhow::Result<ComponentSpecification> {
        let (literals, configuration) = super::stored_configuration(
            &self.metadata.configuration,
            self.configuration_details.as_ref(),
            &self.descriptor.configuration,
            self.metadata
                .supports_port_format_overrides()
                .then_some(PORT_FORMATS_KEY),
            configuration.into(),
        )?;
        let descriptor = self.metadata.descriptor_for(id, &literals)?;
        Ok(ComponentSpecification {
            descriptor,
            role: self.metadata.role,
            completion: self.metadata.completion,
            implementation: self.metadata.implementation.clone(),
            configuration_version: self.metadata.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    // INVARIANT: declared
    #[allow(clippy::expect_used)]
    /// The single construction path: every bound service goes to the plugin
    /// together through its one create entry. Only undeclared and missing
    /// required services are refused; declared services combine freely
    /// (contradictory declarations were refused when the plugin loaded).
    pub(super) fn construct(
        &self,
        mut request: CreateRequest,
        bindings: Bindings,
    ) -> anyhow::Result<PluginComponentProxy> {
        let Bindings {
            admission,
            source_progress,
            output_snapshots,
            input_progress,
            identity,
            processing,
            source_bootstrap,
            delivery_reaction,
            state,
            claims,
        } = bindings;
        let services = &self.metadata.capabilities.services;
        anyhow::ensure!(
            state.is_none() || services.component_state,
            "factory does not declare component state"
        );
        // A declared state service of an admitted source lives with its journal.
        let state = match (state, &admission) {
            (Some(state), _) => Some(state),
            (None, Some(admission))
                if services.component_state && admission.identity().persistent() =>
            {
                Some(admission.component_state()?)
            }
            _ => None,
        };
        let state = state
            .map(crate::plugins::services::component_state::ComponentStateBinding::new)
            .transpose()?;
        // What the resources bound to each slot provide, for the plugin's
        // declaration: the graph's account of every bound slot, as at
        // definition time, completed from the bindings this construction
        // holds (a construction outside a graph has only those): an
        // admission channel's and a processing provider's persistence, and
        // an identity provider.
        let mut bound = claims;
        if let Some(admission) = &admission {
            bound.entry("admission".into()).or_insert_with(|| {
                admission
                    .identity()
                    .persistent()
                    .then(|| {
                        drasi_lib::graph::Claim::component(
                            drasi_lib::graph::Capability::Persistence,
                        )
                    })
                    .into_iter()
                    .collect()
            });
        }
        if let Some(processing) = &processing {
            bound
                .entry("processing".into())
                .or_insert_with(|| processing.claims());
        }
        if identity.is_some() {
            bound.entry("identity".into()).or_insert_with(|| {
                vec![drasi_lib::graph::Claim::component(
                    drasi_lib::graph::Capability::Identity,
                )]
            });
        }
        anyhow::ensure!(
            request.inputs.is_empty() || self.metadata.capabilities.binds_inputs,
            "factory does not bind inputs"
        );
        for (name, bound, declared) in [
            (
                "source admission",
                admission.is_some(),
                services.source_admission,
            ),
            (
                "source progress",
                source_progress.is_some(),
                services.source_progress,
            ),
            (
                "output snapshot reads",
                output_snapshots.is_some(),
                services.output_snapshot_reads,
            ),
            (
                "an identity (activation or on-demand credentials)",
                identity.is_some(),
                services.activation_credentials || services.credentials,
            ),
            (
                "source bootstrap coordination",
                source_bootstrap.is_some(),
                services.bootstrap_coordination,
            ),
            (
                "input progress",
                input_progress.is_some(),
                self.supports_input_progress(),
            ),
        ] {
            anyhow::ensure!(!bound || declared, "factory does not declare {name}");
        }
        for (name, bound, required) in [
            (
                "delivery-reaction delivery",
                delivery_reaction,
                services.delivery_reaction.is_some(),
            ),
            (
                "indexed processing",
                processing.is_some(),
                self.metadata.capabilities.indexed_processing,
            ),
        ] {
            anyhow::ensure!(
                bound == required,
                "factory requires exactly its declared {name} binding"
            );
        }
        if let Some(owner) = &input_progress {
            anyhow::ensure!(
                owner.component_id() == &request.id
                    && request
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.graph_id == owner.graph_id()),
                "input progress belongs to a different graph or component"
            );
        }
        self.validate_configuration(&request.configuration)?;
        let credentials = identity
            .clone()
            .filter(|_| services.credentials)
            .map(|identity| {
                crate::plugins::services::identity::CredentialBinding::new(
                    identity,
                    request.id.as_str(),
                )
            });
        let activation_identity = identity
            .filter(|_| services.activation_credentials)
            .map(|resource| -> anyhow::Result<_> {
                let extension = self.extensions.activation_credentials.context("declared")?;
                request.activation_credentials_bound = true;
                let request_bytes = wire::encode(&request)?;
                // SAFETY: the callback table was validated when it was bound and its context
                // stays retained until release; the call follows the callback's ABI contract.
                let response = unsafe {
                    drasi_plugin_sdk::__host::transport::take_reply(extension.context.context(
                        "plugin callback table lacks an entry it was validated to have",
                    )?(
                        self.raw.state,
                        abi::BorrowedBytes::new(&request_bytes),
                    ))?
                };
                let endpoint: drasi_plugin_sdk::ActivationCredentialContext =
                    wire::decode(&response)?;
                endpoint.validate()?;
                Ok((resource, endpoint))
            })
            .transpose()?;
        request.activation_credentials_bound = activation_identity.is_some();
        let bytes = wire::encode_create_request(&request)?;
        let execution_scope = drasi_lib::observability::ExecutionScope::capture();
        if execution_scope.transport_required() && self.telemetry.is_none() {
            return Err(drasi_lib::observability::TelemetryError::Unsupported(
                "execution context transport",
            )
            .into());
        }
        let context_enabled =
            execution_scope.has_adapter() || !execution_scope.context().is_empty();
        let bytes = if self.telemetry.is_some() {
            drasi_plugin_sdk::__host::telemetry_transport::encode_creation(&bytes)?
        } else {
            anyhow::ensure!(
                execution_scope.context().is_empty(),
                "construction context transport is unsupported"
            );
            bytes
        };
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.raw.vtable };
        let mut component = abi::ComponentHandle::null();
        let output_snapshots = output_snapshots.map(|service| {
            crate::plugins::output::snapshots::OutputSnapshotsBinding::new(
                service.resource,
                service.catalogue,
            )
        });
        let admission_binding = admission.as_ref().map(|admission| {
            crate::plugins::services::admission::AdmissionBinding::new(
                admission,
                self.codec.clone(),
            )
            .with_context_transport(self.telemetry.is_some())
        });
        let progress = source_progress.map(|owner| BoundProgress {
            binding: crate::plugins::services::progress::ProgressBinding::new(&owner),
            owner,
            extension: self.extensions.recovery.expect("declared"),
            retention: None,
        });
        // Borrowed for the create call; the plugin retains what it keeps.
        let admission_table = admission_binding.as_ref().map(|binding| binding.table());
        let progress_table = progress.as_ref().map(|progress| progress.binding.table());
        let snapshots_table = output_snapshots.as_ref().map(|binding| binding.table());
        let credentials_table = credentials.as_ref().map(|binding| binding.table());
        let state_table = state.as_ref().map(|binding| binding.table());
        let create =
            |processing: *const abi::processing::Processing,
             coordinator: *const abi::bootstrap_coordination::BootstrapCoordinatorHandle,
             component: &mut abi::ComponentHandle|
             -> anyhow::Result<()> {
                fn pointer<T>(table: &Option<T>) -> *const T {
                    table.as_ref().map_or(std::ptr::null(), |table| table)
                }
                let services = abi::services::ServiceBindings {
                    admission: pointer(&admission_table),
                    source_progress: pointer(&progress_table),
                    output_snapshots: pointer(&snapshots_table),
                    processing,
                    coordinator,
                    credentials: pointer(&credentials_table),
                    state: pointer(&state_table),
                    delivery_reaction: u32::from(delivery_reaction),
                    ..abi::services::ServiceBindings::none()
                };
                // SAFETY: the callback table was validated when it was bound and its context
                // stays retained until release; the call follows the callback's ABI contract.
                unsafe {
                    take_status(table.create.context(
                        "plugin callback table lacks an entry it was validated to have",
                    )?(
                        self.raw.state,
                        abi::BorrowedBytes::new(&bytes),
                        &services,
                        component,
                    ))?;
                }
                Ok(())
            };
        let create_with_processing =
            |coordinator: *const abi::bootstrap_coordination::BootstrapCoordinatorHandle,
             component: &mut abi::ComponentHandle|
             -> anyhow::Result<()> {
                match &processing {
                    Some(processing) => {
                        processing.with_table(|table| create(table, coordinator, component))
                    }
                    None => create(std::ptr::null(), coordinator, component),
                }
            };
        let telemetry_binding = crate::plugins::telemetry::PluginTelemetryBinding::capture_query(
            self.shared_telemetry,
            self.query_telemetry,
            self.metadata.implementation.name.as_ref(),
        )?;
        crate::plugins::telemetry::scope(telemetry_binding.as_ref(), || {
            match &source_bootstrap {
                Some((coordinator, _, _)) => {
                    coordinator.validate_factory(self.raw.state, &self._plugin)?;
                    coordinator.validate_identity(
                        activation_identity.as_ref().map(|(resource, _)| resource),
                    )?;
                    coordinator.with_source(
                        &request,
                        progress.as_ref().map(|progress| &progress.owner),
                        |coordinator| create_with_processing(coordinator, &mut component),
                    )?;
                }
                None => create_with_processing(std::ptr::null(), &mut component)?,
            }
            Ok(())
        })?;
        // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it
        // to obey that table's contract (the callee's `# Safety`).
        let component = unsafe {
            PluginComponentProxy::new(
                component,
                self.metadata.for_configuration(&request.configuration)?,
                &request,
                self.codec.clone(),
                self.schemas.clone(),
                self._plugin.clone(),
                SourceBindings {
                    admission: admission.zip(admission_binding),
                    progress,
                    input_progress,
                    position_policy: self.extensions.position_policy.map(|extension| {
                        BoundPositionPolicy {
                            extension,
                            policy: None,
                        }
                    }),
                },
                self.telemetry,
                context_enabled && self.telemetry.is_some(),
            )?
            .with_timing_extension(self.timing_telemetry)
            .with_telemetry_binding(telemetry_binding)
        };
        let component = match self.extensions.batching {
            Some(extension) => component.with_batching(extension),
            None => Ok(component),
        }?;
        let source_coordinator = source_bootstrap
            .map(|(coordinator, owned, graph)| {
                crate::plugins::proxy::SourceCoordinator::new(coordinator, owned, graph)
            })
            .transpose()?;
        let component = component
            .with_identity(activation_identity)
            .with_credentials(credentials)
            .with_component_state(state)
            .with_source_coordinator(source_coordinator)
            .with_processing(processing)
            .with_output_snapshots(output_snapshots)
            .with_source_schema(self.extensions.source_schema)?
            .with_output_reads(self.extensions.output_reads, self.extensions.output_follow)?
            .with_management(self.extensions.management)?;
        let description = self.declare_request(&request, component.descriptor(), bound, &[])?;
        Ok(component.with_description(description))
    }
}
