// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    library::PluginOwner,
    proxy::{BoundPositionPolicy, BoundProgress, PluginComponentProxy, SourceBindings},
};
use anyhow::Context as _;
use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::{
    __host::metadata::FactoryMetadata,
    __host::transport::{checked_table, take_status},
    wire::{self, CreateRequest, Scope},
};
use std::{collections::BTreeMap, sync::Arc};

// INVARIANT: a validated configuration schema compiles
#[allow(clippy::expect_used)]
/// The graph's view of a published plugin schema. A field with nested members or
/// items carries its whole structure as its constraint, so the graph checks
/// nested values and refuses literals at nested secret (`writeOnly`)
/// positions.
pub fn runtime_configuration_schema(
    schema: &drasi_plugin_sdk::config::PublishedSchema,
) -> ConfigurationSchema {
    use drasi_plugin_sdk::config::ValueType;
    ConfigurationSchema {
        fields: schema
            .fields
            .iter()
            .map(|(name, field)| {
                let constraint = if field.properties.is_some() || field.items.is_some() {
                    Some(
                        drasi_contracts::ConfigurationConstraint::try_new(field.structure_schema())
                            .expect("a validated configuration schema compiles"),
                    )
                } else {
                    field.constraint.clone()
                };
                (
                    Arc::from(name.as_str()),
                    ConfigurationField {
                        value_type: match field.value_type {
                            ValueType::Boolean => ConfigurationType::Boolean,
                            ValueType::Integer => ConfigurationType::Integer,
                            ValueType::String => ConfigurationType::String,
                            ValueType::ComponentId => ConfigurationType::ComponentId,
                            ValueType::ComponentName => ConfigurationType::ComponentName,
                            ValueType::Object => ConfigurationType::Object,
                            ValueType::Array => ConfigurationType::Array,
                            ValueType::Json => ConfigurationType::Json,
                        },
                        required: field.required,
                        secret: field.secret,
                        constraint,
                    },
                )
            })
            .collect(),
        allow_additional: schema.allow_additional,
    }
}

fn runtime_descriptor(metadata: &FactoryMetadata) -> FactoryDescriptor {
    FactoryDescriptor {
        implementation: metadata.implementation.clone(),
        role: metadata.role,
        configuration_version: metadata.configuration_version,
        configuration: runtime_configuration_schema(&metadata.configuration),
        dependencies: BTreeMap::new(),
    }
}

pub(crate) mod query;
#[cfg(test)]
pub(super) mod recovery_tests;

pub struct PluginComponentFactory {
    /// The telemetry table: execution-context operations.
    telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// The table when it advertises spans, logs or metrics (the shared scope).
    shared_telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// The table when it advertises handled-time timing.
    timing_telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// The table when it advertises query observations and this factory
    /// supports query instrumentation.
    query_telemetry: Option<abi::telemetry::PluginTelemetry>,
    pub(super) query_authoring: std::sync::Mutex<Option<std::sync::Weak<dyn ComponentFactory>>>,
    metadata: FactoryMetadata,
    configuration_details: Option<drasi_plugin_sdk::config::PublishedDetails>,
    descriptor: FactoryDescriptor,
    port_formats: Option<PortFormatCatalogue>,
    raw: abi::FactoryHandle,
    _plugin: Arc<PluginOwner>,
    codec: Arc<BinaryEnvelopeCodec>,
    schemas: Vec<Arc<Schema>>,
    extensions: FactoryExtensions,
}
// SAFETY: `raw` and the telemetry table are plugin handles whose callbacks the ABI requires to
// be thread-safe, and `_plugin` keeps the library loaded; the other fields are thread-safe.
unsafe impl Send for PluginComponentFactory {}
// SAFETY: as for `Send` above.
unsafe impl Sync for PluginComponentFactory {}

/// The validated extension tables a factory's declared services use. Each is
/// present exactly when the factory declares the service (the loader requires
/// the table at load); the position policy is present whenever the library
/// exports it.
#[derive(Clone, Copy, Default)]
pub(super) struct FactoryExtensions {
    pub(super) recovery: Option<abi::recovery::PluginRecovery>,
    pub(super) position_policy: Option<abi::position_policy::PluginPositionPolicy>,
    pub(super) delivery_reaction: Option<abi::delivery_reaction::PluginDeliveryReaction>,
    pub(super) batching: Option<abi::batching::PluginBatching>,
    pub(super) coordination: Option<abi::bootstrap_coordination::PluginBootstrapCoordination>,
    pub(super) activation_credentials:
        Option<abi::activation_credentials::PluginActivationCredentials>,
    pub(super) source_schema: Option<abi::source_schema::PluginSourceSchema>,
    pub(super) output_reads: Option<abi::output_reads::PluginOutputReads>,
    pub(super) output_follow: Option<abi::output_follow::PluginOutputFollow>,
    pub(super) management: Option<abi::management::PluginManagement>,
}

#[derive(Default)]
pub(super) struct ProcessingCreation {
    pub(super) owner: Option<Arc<QuerySourceProgress>>,
    pub(super) replacement: bool,
    pub(super) update_directive: Option<wire::UpdateDirective>,
}

/// Every Host service bound to one construction, delivered to the plugin
/// together through its single create entry. Bind any subset the factory
/// declares (`Capabilities::services`); required services (indexed
/// processing, delivery-reaction delivery) must be present.
#[derive(Default)]
pub struct PluginServices {
    pub admission: Option<Arc<SourceAdmission>>,
    pub source_progress: Option<Arc<QuerySourceProgress>>,
    pub output_snapshots: Option<super::OutputSnapshotsService>,
    /// Graph-owned volatile handled-input tracking; never passed to the plugin.
    pub input_progress: Option<Arc<QuerySourceProgress>>,
    pub identity: Option<Arc<super::IdentityResource>>,
    pub processing: Option<Arc<super::PluginProcessingResource>>,
    pub source_bootstrap: Option<Arc<super::PluginSourceBootstrapResource>>,
    /// Durable component state. A source with admission and no explicit
    /// state keeps its state with its admission journal.
    pub state: Option<drasi_lib::graph::ComponentState>,
}

impl PluginServices {
    /// A source's bootstrap coordinator and the progress owner it shares
    /// with the source.
    pub fn source_bootstrap(
        coordinator: Arc<super::PluginSourceBootstrapResource>,
        progress: super::PluginSourceBootstrapProgress,
    ) -> Self {
        let super::PluginSourceBootstrapProgress::Single(owner) = progress;
        Self {
            source_progress: Some(owner),
            source_bootstrap: Some(coordinator),
            ..Default::default()
        }
    }
}

/// The bound services of one construction after the Host prepared them.
#[derive(Default)]
struct Bindings {
    admission: Option<Arc<SourceAdmission>>,
    source_progress: Option<Arc<QuerySourceProgress>>,
    output_snapshots: Option<super::OutputSnapshotsService>,
    input_progress: Option<Arc<QuerySourceProgress>>,
    identity: Option<Arc<super::IdentityResource>>,
    processing: Option<super::processing::ProcessingBinding>,
    source_bootstrap: Option<(
        Arc<super::PluginSourceBootstrapResource>,
        bool,
        Option<drasi_lib::graph::OutputCatalogue>,
    )>,
    delivery_reaction: bool,
    state: Option<drasi_lib::graph::ComponentState>,
}

impl PluginComponentFactory {
    pub(super) unsafe fn new(
        metadata: FactoryMetadata,
        raw: abi::FactoryHandle,
        plugin: Arc<PluginOwner>,
        codec: Arc<BinaryEnvelopeCodec>,
        schemas: Vec<Arc<Schema>>,
        extensions: FactoryExtensions,
    ) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        anyhow::ensure!(
            !raw.state.is_null()
                && table.create.is_some()
                && table.assess.is_some()
                && table.release.is_some(),
            "incomplete factory table"
        );
        let services = &metadata.capabilities.services;
        anyhow::ensure!(
            extensions.recovery.is_some() == services.source_progress
                && extensions.delivery_reaction.is_some() == services.delivery_reaction.is_some()
                && extensions.batching.is_some() == services.reaction_batching
                && extensions.coordination.is_some() == services.bootstrap_coordination
                && extensions.activation_credentials.is_some() == services.activation_credentials,
            "factory services do not match their extension tables"
        );
        // Every resource dependency comes from the factory's declaration.
        let mut descriptor = runtime_descriptor(&metadata);
        let optional = |mut requirement: ResourceRequirement| {
            requirement.minimum = 0;
            requirement
        };
        if services.source_admission {
            descriptor.dependencies.insert(
                Arc::from("admission"),
                optional(ResourceRequirement::exactly_one::<QosChannel>(
                    ResourceRole::StateStore,
                )),
            );
        }
        // The source's progress is its own port view, which the graph keeps
        // from its subscribers. This optional binding names the index storage
        // that keeps the view across a crash.
        if services.source_progress {
            descriptor.dependencies.insert(
                Arc::from("source_progress"),
                optional(
                    ResourceRequirement::exactly_one::<QueryIndexProviderResource>(
                        ResourceRole::IndexBackend,
                    ),
                ),
            );
        }
        if services.delivery_reaction.is_none()
            && metadata.capabilities.committed_input_progress.is_none()
            && (metadata.role == ComponentRole::Transformer
                || (metadata.role == ComponentRole::Reaction
                    && metadata.completion == Some(ReactionCompletion::Handled)))
        {
            descriptor.dependencies.insert(
                "input_progress".into(),
                optional(ResourceRequirement::exactly_one::<
                    QuerySourceProgressResource,
                >(ResourceRole::Checkpoint)),
            );
        }
        if services.activation_credentials || services.credentials {
            descriptor.dependencies.insert(
                "identity".into(),
                optional(ResourceRequirement::exactly_one::<super::IdentityResource>(
                    ResourceRole::Identity,
                )),
            );
        }
        if services.delivery_reaction.is_some() {
            descriptor.dependencies.insert(
                "delivery".into(),
                ResourceRequirement::exactly_one::<drasi_lib::graph::DeliveryReactionResource>(
                    ResourceRole::IndexBackend,
                ),
            );
        }
        if services.output_snapshot_reads {
            descriptor.dependencies.insert(
                "output_snapshots".into(),
                optional(ResourceRequirement::exactly_one::<
                    super::PluginOutputSnapshotsResource,
                >(ResourceRole::OutputCatalogue)),
            );
        }
        if metadata.capabilities.indexed_processing {
            descriptor.dependencies.insert(
                "processing".into(),
                ResourceRequirement::exactly_one::<super::PluginProcessingResource>(
                    ResourceRole::StateStore,
                ),
            );
        }
        let port_formats = metadata
            .supports_port_format_overrides()
            .then(|| metadata.port_catalogue())
            .transpose()?;
        Ok(Self {
            telemetry: None,
            shared_telemetry: None,
            timing_telemetry: None,
            query_telemetry: None,
            query_authoring: std::sync::Mutex::new(None),
            descriptor,
            port_formats,
            metadata,
            configuration_details: None,
            raw,
            _plugin: plugin,
            codec,
            schemas,
            extensions,
        })
    }
    pub fn metadata(&self) -> &FactoryMetadata {
        &self.metadata
    }
    /// Bind the library's telemetry table for the telemetry its
    /// capabilities advertise, and its query instrumentation when this
    /// factory supports it.
    pub(super) fn with_telemetry(
        mut self,
        table: abi::telemetry::PluginTelemetry,
    ) -> anyhow::Result<Self> {
        use abi::telemetry::{HANDLED_TIMING, LOGS, METRICS, QUERY_OBSERVATIONS, SPANS};
        self.telemetry = Some(table);
        self.shared_telemetry =
            (table.capabilities & (SPANS | LOGS | METRICS) != 0).then_some(table);
        self.timing_telemetry = (table.capabilities & HANDLED_TIMING != 0).then_some(table);
        if table.capabilities & QUERY_OBSERVATIONS == 0 {
            return Ok(self);
        }
        let mut supported = u32::MAX;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(table.supports_query_factory.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.raw.state, &mut supported))?
        };
        anyhow::ensure!(supported <= 1, "invalid query instrumentation capability");
        if supported == 1 {
            anyhow::ensure!(
                self.metadata.role == ComponentRole::Transformer
                    && self.metadata.semantic_kind() == ComponentSemanticKind::Query,
                "query instrumentation requires a semantic query transformer"
            );
            self.query_telemetry = Some(table);
        }
        Ok(self)
    }

    pub fn supports_execution_context(&self) -> bool {
        self.telemetry.is_some()
    }

    /// The telemetry this factory's components produce; query observations
    /// only when the factory supports query instrumentation.
    pub fn telemetry_capabilities(&self) -> u32 {
        let capabilities = self.telemetry.map_or(0, |table| {
            table.capabilities & !abi::telemetry::QUERY_OBSERVATIONS
        });
        capabilities
            | self.query_telemetry.map_or(0, |table| {
                table.capabilities & abi::telemetry::QUERY_OBSERVATIONS
            })
    }

    /// Ask the actual plugin factory to assess a change without constructing or
    /// mutating an instance. A plan does not authorize discarding retained work.
    pub fn plan_update_request(
        &self,
        request: &drasi_plugin_sdk::wire::UpdateRequest,
    ) -> anyhow::Result<drasi_contracts::ComponentUpdatePlan> {
        anyhow::ensure!(
            !self.metadata.capabilities.update_modes.is_empty(),
            "factory does not support managed updates"
        );
        anyhow::ensure!(
            request.current.id == request.proposed.id,
            "an update cannot change the component UUID"
        );
        anyhow::ensure!(
            request.proposed.implementation == self.metadata.implementation
                && request.proposed.configuration_version == self.metadata.configuration_version,
            "update targets a different factory or configuration version"
        );
        self.validate_configuration(&request.proposed.configuration)?;
        let payload = serde_json::to_vec(request)?;
        anyhow::ensure!(
            payload.len() <= abi::MAX_MESSAGE_BYTES,
            "update request exceeds size limit"
        );
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(self.raw.vtable)? };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let response = unsafe {
            drasi_plugin_sdk::__host::transport::take_reply(table
                .assess
                .context("validated factory assessment")?(
                self.raw.state,
                abi::BorrowedBytes::new(&payload),
            ))?
        };
        anyhow::ensure!(
            response.len() <= abi::MAX_MESSAGE_BYTES,
            "update plan exceeds size limit"
        );
        let assessment: Assessment = serde_json::from_slice(&response)?;
        let plan = match assessment {
            Assessment::Unsupported { reason } => {
                anyhow::bail!("factory reports the update as unsupported: {reason}")
            }
            supported => supported.plan().context("supported assessment")?,
        };
        anyhow::ensure!(
            self.metadata.capabilities.update_modes.contains(&plan.mode),
            "factory returned an undeclared update mode"
        );
        Ok(plan)
    }
    pub fn supports_activation_credentials(&self) -> bool {
        self.extensions.activation_credentials.is_some()
    }

    fn request(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Option<Scope>,
        inputs: Vec<InputBinding>,
    ) -> CreateRequest {
        CreateRequest {
            inputs,
            id,
            implementation: self.metadata.implementation.clone(),
            configuration_version: self.metadata.configuration_version,
            configuration,
            scope,
            activation_credentials_bound: false,
            update_directive: None,
        }
    }

    pub fn supports_source_bootstrap(&self) -> bool {
        self.extensions.coordination.is_some()
    }
    /// The source's bootstrap coordinator. `identity` binds activation
    /// credentials, which the factory must declare.
    pub fn create_source_bootstrap(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        progress: super::PluginSourceBootstrapProgress,
        identity: Option<Arc<super::IdentityResource>>,
    ) -> anyhow::Result<Arc<super::PluginSourceBootstrapResource>> {
        anyhow::ensure!(
            identity.is_none() || self.extensions.activation_credentials.is_some(),
            "source bootstrap identity requires activation credentials"
        );
        let extension = self
            .extensions
            .coordination
            .ok_or_else(|| anyhow::anyhow!("factory has no source bootstrap coordinator"))?;
        anyhow::ensure!(
            self.metadata.capabilities.services.source_progress,
            "source bootstrap progress mode does not match its source factory"
        );
        self.validate_configuration(&configuration)?;
        let telemetry = super::telemetry::PluginTelemetryBinding::capture(
            self.shared_telemetry,
            self.metadata.implementation.name.as_ref(),
        )?;
        let mut request = self.request(id, configuration, Some(scope), Vec::new());
        request.activation_credentials_bound = identity.is_some();
        super::PluginSourceBootstrapResource::create(
            request,
            progress,
            extension,
            self.raw.state,
            self._plugin.clone(),
            identity,
            telemetry,
        )
    }
    pub(super) fn with_configuration_details(
        mut self,
        details: Option<drasi_plugin_sdk::config::PublishedDetails>,
    ) -> Self {
        self.configuration_details = details;
        self
    }
    pub fn configuration_details(&self) -> Option<&drasi_plugin_sdk::config::PublishedDetails> {
        self.configuration_details.as_ref()
    }
    pub fn configuration_schema(&self) -> serde_json::Value {
        drasi_plugin_sdk::config::json_schema(
            &self.metadata.configuration,
            self.configuration_details(),
        )
    }
    fn validate_configuration(&self, configuration: &serde_json::Value) -> anyhow::Result<()> {
        self.metadata.configuration.validate(configuration)?;
        if let Some(details) = &self.configuration_details {
            details.validate(configuration)?;
        }
        Ok(())
    }
    pub fn delivery_reaction_mode(&self) -> Option<drasi_plugin_sdk::DeliveryReactionMode> {
        self.metadata.capabilities.services.delivery_reaction
    }
    /// The creation request a graph construction context describes.
    fn context_request(
        &self,
        context: &ConstructionContext,
        update_directive: Option<drasi_plugin_sdk::wire::UpdateDirective>,
    ) -> CreateRequest {
        CreateRequest {
            id: context.component_id.clone(),
            implementation: context.specification.implementation.clone(),
            configuration_version: context.specification.configuration_version,
            configuration: serde_json::Value::Object(
                context
                    .configuration()
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.clone()))
                    .collect(),
            ),
            inputs: if self.metadata.capabilities.binds_inputs {
                context.input_bindings().to_vec()
            } else {
                Vec::new()
            },
            activation_credentials_bound: false,
            update_directive,
            scope: Some(Scope {
                instance_id: context.instance_id.to_string(),
                graph_id: context.graph_id.to_string(),
                generation: context.generation.0,
            }),
        }
    }
    /// Ask the plugin's pure describer for the instance `request` constructs.
    pub(super) fn describe_request(
        &self,
        request: &CreateRequest,
        descriptor: &ComponentDescriptor,
        dependencies: drasi_lib::graph::DependencyCapabilities,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        let payload = serde_json::to_vec(&drasi_plugin_sdk::wire::DescribeRequest {
            request: request.clone(),
            descriptor: descriptor.clone(),
            dependencies,
        })?;
        anyhow::ensure!(
            payload.len() <= abi::MAX_METADATA_BYTES,
            "describe request exceeds size limit"
        );
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(self.raw.vtable)? };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let response = unsafe {
            drasi_plugin_sdk::__host::transport::take_reply(table
                .describe
                .context("validated factory describer")?(
                self.raw.state,
                abi::BorrowedBytes::new(&payload),
            ))?
        };
        anyhow::ensure!(
            response.len() <= abi::MAX_METADATA_BYTES,
            "description exceeds size limit"
        );
        let description: drasi_lib::graph::ComponentDescription =
            serde_json::from_slice(&response)?;
        let description = self.with_bootstrap_facts(description, descriptor)?;
        description
            .validate(descriptor)
            .map_err(|reason| anyhow::anyhow!("invalid description: {reason}"))?;
        anyhow::ensure!(
            self.delivery_reaction_mode().is_none() || description.has_keyed_inputs(),
            "delivery reaction {} must declare the delivery guarantee of its identity-keyed inputs",
            self.metadata.implementation.name
        );
        Ok(description)
    }
    /// The Host owns the bootstrap ports it adds to every instance, so it
    /// declares their facts: a source relays its consumers' sessions to the
    /// provider on its bootstrap input (whose namespace it is) and completes
    /// them as that provider does; a transformer accepts the initialization
    /// its capability names and serves committed output snapshots. Plugins
    /// declare no bootstrap port facts, and only a source offers coordination.
    fn with_bootstrap_facts(
        &self,
        description: drasi_lib::graph::ComponentDescription,
        descriptor: &ComponentDescriptor,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        use drasi_contracts::{BootstrapInputDescription, BootstrapOutputDescription};
        use drasi_lib::graph::PortDescription;
        anyhow::ensure!(
            !description.ports.values().any(|port| matches!(
                port,
                PortDescription::BootstrapInput(_) | PortDescription::BootstrapOutput(_)
            )),
            "plugins do not declare bootstrap port facts; the host owns those ports"
        );
        anyhow::ensure!(
            (description.coordination.is_none() && description.element_identity.is_none())
                || self.metadata.role == ComponentRole::Source,
            "only a source declares bootstrap coordination or element identity"
        );
        anyhow::ensure!(
            description.coordination.is_none() || self.supports_source_bootstrap(),
            "source declares bootstrap coordination without a coordinator"
        );
        let capabilities = &self.metadata.capabilities;
        let input = match self.metadata.role {
            ComponentRole::Source => BootstrapInputDescription::SOURCE_RELAY,
            _ if capabilities.quiescent_bootstrap.is_some() => BootstrapInputDescription::QUIESCENT,
            _ if capabilities.bounded_bootstrap.is_some() => BootstrapInputDescription::BOUNDED,
            _ => BootstrapInputDescription::DURABLE,
        };
        let output = match self.metadata.role {
            ComponentRole::Source => BootstrapOutputDescription::RELAYED,
            _ => BootstrapOutputDescription::OUTPUT_SNAPSHOT,
        };
        Ok(description.with_bootstrap_ports(descriptor, input, output))
    }
    fn supports_input_progress(&self) -> bool {
        self.descriptor.dependencies.contains_key("input_progress")
    }
    /// A Host-owned delivery reaction; `inputs` are its declared incoming edges.
    pub async fn create_delivery_reaction(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
        options: DeliveryOptions,
        inputs: Vec<InputBinding>,
    ) -> anyhow::Result<super::PluginDeliveryReactionProxy> {
        self.create_delivery_reaction_request(
            self.request(id, configuration, Some(scope), inputs),
            Bindings::default(),
            provider,
            options,
        )
        .await
    }

    /// A Host-owned delivery reaction, constructed with every other service bound to it.
    async fn create_delivery_reaction_request(
        &self,
        request: CreateRequest,
        mut bindings: Bindings,
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
        options: DeliveryOptions,
    ) -> anyhow::Result<super::PluginDeliveryReactionProxy> {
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
        super::PluginDeliveryReactionProxy::new(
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
            },
        )
    }

    /// Construct a transformer with the actual graph-owned index provider.
    /// Index resources are acquired on start and retained through cleanup.
    pub fn create_component_with_processing(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
    ) -> anyhow::Result<PluginComponentProxy> {
        self.create_component_with_processing_resource(
            id,
            configuration,
            scope,
            &super::PluginProcessingResource::new(provider),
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
        resource: &super::PluginProcessingResource,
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

    fn processing_binding(
        &self,
        id: &ComponentId,
        scope: &Scope,
        resource: &super::PluginProcessingResource,
        creation: ProcessingCreation,
    ) -> anyhow::Result<super::processing::ProcessingBinding> {
        super::processing::ProcessingBinding::new(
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

    pub(super) fn create_processing_component(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        resource: &super::PluginProcessingResource,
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

    /// Original, literal construction recipe; the graph retains this for pending
    /// and failed construction. Live configuration is read from the component,
    /// not from a second mutable configuration registry.
    pub fn specification(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
    ) -> anyhow::Result<ComponentSpecification> {
        self.validate_configuration(&configuration)?;
        let descriptor = self.metadata.descriptor_for(id, &configuration)?;
        let configuration = configuration
            .as_object()
            .context("validated object")?
            .iter()
            .map(|(name, value)| {
                (
                    Arc::from(name.as_str()),
                    ConfigurationValue::Literal(value.clone()),
                )
            })
            .collect();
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
    fn construct(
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
            .map(super::services::component_state::ComponentStateBinding::new)
            .transpose()?;
        // The declared capabilities of the bindings this construction holds,
        // for the plugin's describer: an admission channel's producer
        // identity and a processing provider's durability.
        let mut dependencies = drasi_lib::graph::DependencyCapabilities::new();
        if let Some(admission) = &admission {
            dependencies.insert(
                "admission".into(),
                vec![if admission.identity().persistent() {
                    drasi_lib::graph::ResourceCapabilities::DURABLE
                } else {
                    drasi_lib::graph::ResourceCapabilities::VOLATILE
                }],
            );
        }
        if let Some(processing) = &processing {
            dependencies.insert("processing".into(), vec![processing.capabilities()]);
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
                super::services::identity::CredentialBinding::new(identity, request.id.as_str())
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
            super::output::snapshots::OutputSnapshotsBinding::new(
                service.resource,
                service.catalogue,
            )
        });
        let admission_binding = admission.as_ref().map(|admission| {
            super::services::admission::AdmissionBinding::new(admission, self.codec.clone())
                .with_context_transport(self.telemetry.is_some())
        });
        let progress = source_progress.map(|owner| BoundProgress {
            binding: super::services::progress::ProgressBinding::new(&owner),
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
        let telemetry_binding = super::telemetry::PluginTelemetryBinding::capture_query(
            self.shared_telemetry,
            self.query_telemetry,
            self.metadata.implementation.name.as_ref(),
        )?;
        super::telemetry::scope(telemetry_binding.as_ref(), || {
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
                super::proxy::SourceCoordinator::new(coordinator, owned, graph)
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
        let description = self.describe_request(&request, component.descriptor(), dependencies)?;
        Ok(component.with_description(description))
    }
}
impl Drop for PluginComponentFactory {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { (*self.raw.vtable).release.expect("validated")(self.raw.state) };
    }
}

#[async_trait]
impl ComponentFactory for PluginComponentFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    /// The plugin's own declaration, from its pure describer, for the
    /// resolved configuration and the declared capabilities of the bound
    /// resources. The Host interprets none of the configuration.
    fn describe(
        &self,
        context: &ConstructionContext,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        let request = self.context_request(context, None);
        self.describe_request(
            &request,
            &context.specification.descriptor,
            context.dependency_capabilities(),
        )
    }
    fn port_formats(&self) -> Option<&PortFormatCatalogue> {
        self.port_formats.as_ref()
    }
    fn primary_ports(&self) -> PortPrimaries {
        self.metadata.capabilities.primary_ports.clone()
    }
    fn binds_inputs(&self) -> bool {
        self.metadata.capabilities.binds_inputs
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
    ) -> anyhow::Result<ComponentSpecification> {
        self.specification(id, configuration)
    }
    fn record_schemas(&self) -> Vec<Arc<Schema>> {
        self.schemas.clone()
    }
    /// A stateful transformer rebuilds its own state from its inputs or
    /// provider when an update directive resets it.
    fn supports_state_reconstruction(&self) -> bool {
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
        let request = |specification: &ComponentSpecification| -> anyhow::Result<CreateRequest> {
            Ok(CreateRequest {
                id: specification.descriptor.id().clone(),
                implementation: specification.implementation.clone(),
                configuration_version: specification.configuration_version,
                configuration: literal_configuration(specification)?,
                scope: None,
                inputs: Vec::new(),
                activation_credentials_bound: false,
                update_directive: None,
            })
        };
        self.plan_update_request(&wire::UpdateRequest {
            current: request(current)?,
            proposed: request(proposed)?,
        })
    }
    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            specification.implementation == self.metadata.implementation
                && specification.configuration_version == self.metadata.configuration_version
                && specification.role == self.metadata.role
                && specification.completion == self.metadata.completion,
            "factory implementation, version, role or completion mismatch"
        );
        if specification.dependencies.contains_key("catalog") {
            if self.supports_query_authoring() {
                anyhow::bail!(
                    "query implementation '{}' does not bind a query result catalog; \
                     declare the query with implementation '{}' to use a 'catalog' dependency",
                    self.metadata.implementation.name,
                    super::factory::query::continuous_query_implementation(
                        &self.metadata.implementation
                    )?
                    .name
                );
            }
            anyhow::bail!(
                "implementation '{}' does not accept a query result catalog",
                self.metadata.implementation.name
            );
        }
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
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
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
        // answer for this context's declared resource capabilities.
        let description =
            ComponentFactory::describe(self, &context).map_err(ComponentCreationError::terminal)?;
        let directive = context.update_directive().map(update_directive);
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
                .resources::<super::PluginOutputSnapshotsResource>("output_snapshots")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
                .map(|resource| super::OutputSnapshotsService {
                    resource,
                    catalogue: context.output_catalogue().clone(),
                })
        } else {
            None
        };
        let identity = if bound("identity") {
            context
                .resources::<super::IdentityResource>("identity")
                .map_err(ComponentCreationError::terminal)?
                .into_iter()
                .next()
        } else {
            None
        };
        let processing = if self.metadata.capabilities.indexed_processing {
            let resource = context
                .resources::<super::PluginProcessingResource>("processing")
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
                        replacement: context.is_replacement()
                            && context.update_directive().is_none(),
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
        let source_bootstrap =
            if description.coordination.is_some() && !context.bootstrap_producers().is_empty() {
                let owners = source_progress
                    .as_ref()
                    .map(|owner| super::PluginSourceBootstrapProgress::Single(owner.clone()));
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
                            identity.clone().filter(|_| {
                                self.metadata.capabilities.services.activation_credentials
                            }),
                        )?;
                        let declared = description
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
                        "missing consumer delivery resource"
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
                    super::proxy::plugin_failure_disposition(failure)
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

pub(super) fn literal_configuration(
    specification: &ComponentSpecification,
) -> anyhow::Result<serde_json::Value> {
    specification
        .configuration
        .iter()
        .map(|(name, value)| {
            let Some(value) = value.literal() else {
                anyhow::bail!(
                    "update assessment requires literal configuration; unresolved references cannot be assessed"
                );
            };
            Ok((name.to_string(), value))
        })
        .collect::<anyhow::Result<serde_json::Map<_, _>>>()
        .map(serde_json::Value::Object)
}

pub(super) fn update_directive(directive: &ComponentUpdateDirective) -> wire::UpdateDirective {
    wire::UpdateDirective {
        operation_id: directive.operation_id.to_string(),
        plan: directive.plan,
    }
}

impl TransactionalTransformerFactory for PluginComponentFactory {
    fn implementation(&self) -> ImplementationIdentity {
        self.metadata.implementation.clone()
    }
    fn configuration_version(&self) -> u32 {
        self.metadata.configuration_version
    }
    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalTransformer>> {
        anyhow::ensure!(
            self.metadata.capabilities.transactional,
            "factory did not opt into transaction participation"
        );
        anyhow::ensure!(
            definition.implementation == self.metadata.implementation
                && definition.configuration_version == self.metadata.configuration_version,
            "transaction implementation/configuration version mismatch"
        );
        Ok(Box::new(
            self.create_component(definition.id.clone(), definition.configuration.clone())?
                .into_transactional()?,
        ))
    }
}
