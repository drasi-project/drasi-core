// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Factory construction, metadata, update planning, request building and configuration validation.

use super::*;

impl PluginComponentFactory {
    pub(in crate::plugins) unsafe fn new(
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
                && table.validate.is_some()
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
                optional(ResourceRequirement::exactly_one::<
                    crate::plugins::IdentityResource,
                >(ResourceRole::Identity)),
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
                    crate::plugins::PluginOutputSnapshotsResource,
                >(ResourceRole::OutputCatalogue)),
            );
        }
        if services.component_state {
            descriptor.dependencies.insert(
                "state".into(),
                optional(
                    ResourceRequirement::exactly_one::<QueryIndexProviderResource>(
                        ResourceRole::IndexBackend,
                    ),
                ),
            );
        }
        if metadata.capabilities.indexed_processing {
            descriptor.dependencies.insert(
                "processing".into(),
                ResourceRequirement::exactly_one::<crate::plugins::PluginProcessingResource>(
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
            query_authoring: std::sync::OnceLock::new(),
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
    pub(in crate::plugins) fn with_telemetry(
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

    pub(super) fn request(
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
        progress: crate::plugins::PluginSourceBootstrapProgress,
        identity: Option<Arc<crate::plugins::IdentityResource>>,
    ) -> anyhow::Result<Arc<crate::plugins::PluginSourceBootstrapResource>> {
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
        let telemetry = crate::plugins::telemetry::PluginTelemetryBinding::capture(
            self.shared_telemetry,
            self.metadata.implementation.name.as_ref(),
        )?;
        let mut request = self.request(id, configuration, Some(scope), Vec::new());
        request.activation_credentials_bound = identity.is_some();
        crate::plugins::PluginSourceBootstrapResource::create(
            request,
            progress,
            extension,
            self.raw.state,
            self._plugin.clone(),
            identity,
            telemetry,
        )
    }
    pub(in crate::plugins) fn with_configuration_details(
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
    pub(super) fn validate_configuration(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<()> {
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
    pub(super) fn context_request(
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
    /// The plugin's schema and its own configuration check, run again on the
    /// values `context` resolved for this build (3.10, 5.4): a refusal names
    /// the setting and the references in it.
    pub(super) fn check_resolved(&self, context: &ConstructionContext) -> anyhow::Result<()> {
        let request = self.context_request(context, None);
        let refusal = match self.validate_configuration(&request.configuration) {
            Err(error) => drasi_contracts::ConfigurationRefusal::from_error(&error),
            Ok(()) => match self.check_request(&request, &[], &context.specification) {
                Ok(()) => return Ok(()),
                Err(refusal) => refusal,
            },
        };
        let top = refusal
            .field
            .as_deref()
            .map(|field| field.split(['.', '[']).next().unwrap_or(field));
        let mut references = Vec::new();
        for (name, value) in &context.specification.configuration {
            if top.is_none_or(|top| top == name.as_ref()) {
                written_references(value, &mut references);
            }
        }
        let setting = refusal
            .field
            .as_deref()
            .map_or_else(String::new, |field| format!(" at `{field}`"));
        if references.is_empty() {
            anyhow::bail!("the configuration is refused{setting}: {}", refusal.message);
        }
        anyhow::bail!(
            "the configuration is refused{setting} with {} as resolved for this build: {}",
            references.join(", "),
            refusal.message
        )
    }
    /// Ask the plugin's own configuration check whether it accepts the
    /// configuration of `request`, whose values at the JSON pointers
    /// `unresolved` are secret placeholders.
    pub(in crate::plugins) fn check_request(
        &self,
        request: &CreateRequest,
        unresolved: &[String],
        specification: &ComponentSpecification,
    ) -> std::result::Result<(), drasi_contracts::ConfigurationRefusal> {
        use drasi_contracts::ConfigurationRefusal;
        let ask = || -> anyhow::Result<Option<ConfigurationRefusal>> {
            let payload = serde_json::to_vec(&drasi_plugin_sdk::wire::ValidateRequest {
                request: request.clone(),
                unresolved: unresolved.to_vec(),
                bindings: specification
                    .dependencies
                    .keys()
                    .map(|name| name.to_string())
                    .collect(),
            })?;
            anyhow::ensure!(
                payload.len() <= abi::MAX_METADATA_BYTES,
                "configuration check request exceeds size limit"
            );
            // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
            // unaligned pointers and reads only the header until it matches.
            let table = unsafe { checked_table(self.raw.vtable)? };
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            let response = unsafe {
                drasi_plugin_sdk::__host::transport::take_reply(table
                    .validate
                    .context("validated factory configuration check")?(
                    self.raw.state,
                    abi::BorrowedBytes::new(&payload),
                ))?
            };
            anyhow::ensure!(
                response.len() <= abi::MAX_METADATA_BYTES,
                "configuration refusal exceeds size limit"
            );
            Ok(serde_json::from_slice(&response)?)
        };
        match ask() {
            Ok(None) => Ok(()),
            Ok(Some(refusal)) => Err(refusal),
            Err(error) => Err(ConfigurationRefusal::new(format!(
                "the plugin could not check the configuration: {error:#}"
            ))),
        }
    }
    /// Ask the plugin's pure describer for the instance `request` constructs.
    pub(in crate::plugins) fn describe_request(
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
    pub(super) fn with_bootstrap_facts(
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
    pub(super) fn supports_input_progress(&self) -> bool {
        self.descriptor.dependencies.contains_key("input_progress")
    }
}

/// The references written in `value` that are not secrets, as written.
fn written_references(value: &ConfigurationValue, found: &mut Vec<String>) {
    match value {
        ConfigurationValue::Literal(_) | ConfigurationValue::Reference { secret: true, .. } => {}
        ConfigurationValue::Reference { key, .. } | ConfigurationValue::Fallback { key, .. } => {
            found.push(format!("`${{{key}}}`"));
        }
        ConfigurationValue::Object(members) => {
            for member in members.values() {
                written_references(member, found);
            }
        }
        ConfigurationValue::Array(items) => {
            for item in items {
                written_references(item, found);
            }
        }
    }
}
