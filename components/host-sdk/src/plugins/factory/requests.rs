// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Factory construction, metadata, update planning, request building and configuration validation.

use super::*;

impl PluginComponentFactory {
    pub(in crate::plugins) unsafe fn new(
        mut metadata: FactoryMetadata,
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
                && table.declare.is_some()
                && table.release.is_some(),
            "incomplete factory table"
        );
        // The delivery tracking the Host binds to a delivery reaction's
        // `delivery` slot keeps its progress across a restart, so every
        // instance requires `persistence` of that slot (a common field's
        // requirement, which DrasiLib adds to the kind's lists).
        if metadata.capabilities.services.delivery_reaction.is_some() {
            let claim = delivery_persistence();
            let lists = &mut metadata.kind_capabilities;
            lists.may_require.retain(|listed| listed != &claim);
            if !lists.requires.contains(&claim) {
                lists.requires.push(claim);
            }
        }
        // The Host reads and writes the store behind each service it gives
        // a plugin, so it states which storage service that takes. A
        // delivery reaction's `delivery` slot is always bound; the
        // requirement of any other slot applies only while it is bound.
        for (slot, claim) in storage_services(&metadata) {
            let lists = &mut metadata.kind_capabilities;
            if lists.requires.contains(&claim) || lists.may_require.contains(&claim) {
                continue;
            }
            if slot == DELIVERY_SLOT {
                lists.requires.push(claim);
            } else {
                lists.may_require.push(claim);
            }
        }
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
                    ResourcePurpose::State,
                )),
            );
        }
        // The source's progress is its own port view, which the graph keeps
        // from its subscribers. This optional binding names the index storage
        // that keeps the view across a crash.
        if services.source_progress {
            descriptor.dependencies.insert(
                Arc::from("source_progress"),
                optional(ResourceRequirement::exactly_one::<QueryStateStoreResource>(
                    ResourcePurpose::StateStore,
                )),
            );
        }
        if services.delivery_reaction.is_none()
            && metadata.capabilities.committed_input_progress.is_none()
            && (metadata.role == ComponentRole::ContinuousModel
                || (metadata.role == ComponentRole::Reaction
                    && metadata.completion == Some(ReactionCompletion::Handled)))
        {
            descriptor.dependencies.insert(
                "input_progress".into(),
                optional(ResourceRequirement::exactly_one::<
                    QuerySourceProgressResource,
                >(ResourcePurpose::Checkpoint)),
            );
        }
        if services.activation_credentials || services.credentials {
            descriptor.dependencies.insert(
                "identity".into(),
                optional(ResourceRequirement::exactly_one::<
                    crate::plugins::IdentityResource,
                >(ResourcePurpose::Identity)),
            );
        }
        if services.delivery_reaction.is_some() {
            descriptor.dependencies.insert(
                "delivery".into(),
                ResourceRequirement::exactly_one::<drasi_lib::graph::DeliveryReactionResource>(
                    ResourcePurpose::StateStore,
                ),
            );
        }
        if services.output_snapshot_reads {
            descriptor.dependencies.insert(
                "output_snapshots".into(),
                optional(ResourceRequirement::exactly_one::<
                    crate::plugins::PluginOutputSnapshotsResource,
                >(ResourcePurpose::OutputCatalogue)),
            );
        }
        if services.component_state {
            descriptor.dependencies.insert(
                "state".into(),
                optional(ResourceRequirement::exactly_one::<QueryStateStoreResource>(
                    ResourcePurpose::StateStore,
                )),
            );
        }
        if metadata.capabilities.indexed_processing {
            descriptor.dependencies.insert(
                "processing".into(),
                ResourceRequirement::exactly_one::<crate::plugins::PluginProcessingResource>(
                    ResourcePurpose::State,
                ),
            );
        }
        let port_formats = metadata
            .supports_port_format_overrides()
            .then(|| metadata.port_catalogue())
            .transpose()?;
        let mut factory = Self {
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
        };
        if factory.supports_query_authoring() {
            // The declared-query face binds the store directly instead of
            // through `processing`; both forms publish the same kind lists.
            let claim =
                drasi_contracts::Claim::slot(drasi_contracts::Capability::IndexedState, "indexes");
            let lists = &mut factory.metadata.kind_capabilities;
            if !lists.requires.contains(&claim) && !lists.may_require.contains(&claim) {
                lists.may_require.push(claim);
            }
        }
        Ok(factory)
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
                self.metadata.role == ComponentRole::ContinuousModel,
                "query instrumentation requires a continuous model"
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
        self.create_source_bootstrap_for(id, configuration, scope, progress, identity, None)
    }

    /// [`Self::create_source_bootstrap`] for a source built with
    /// `update_directive`: the source must match its coordinator's creation
    /// request, directive included.
    pub(in crate::plugins) fn create_source_bootstrap_for(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        progress: crate::plugins::PluginSourceBootstrapProgress,
        identity: Option<Arc<crate::plugins::IdentityResource>>,
        update_directive: Option<wire::UpdateDirective>,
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
        request.update_directive = update_directive;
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
    /// Ask the plugin's pure `declare` for the instance `request` constructs,
    /// whose values at the JSON pointers `unresolved` are secret placeholders
    /// and whose slots' resources provide `bound`. The Host adds the facts of
    /// the bootstrap ports it owns. A refusal of the configuration is an
    /// error carrying the plugin's [`drasi_contracts::ConfigurationRefusal`];
    /// any other error is a defect of the plugin or of the call.
    pub(in crate::plugins) fn declare_request(
        &self,
        request: &CreateRequest,
        descriptor: &ComponentDescriptor,
        bound: drasi_lib::graph::BoundClaims,
        unresolved: &[String],
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        let bound_slots: Vec<String> = bound.keys().cloned().collect();
        let payload = serde_json::to_vec(&drasi_plugin_sdk::wire::DeclareRequest {
            request: request.clone(),
            descriptor: descriptor.clone(),
            bound,
            unresolved: unresolved.to_vec(),
        })?;
        anyhow::ensure!(
            payload.len() <= abi::MAX_METADATA_BYTES,
            "declare request exceeds size limit"
        );
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(self.raw.vtable)? };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let response = unsafe {
            drasi_plugin_sdk::__host::transport::take_reply(table
                .declare
                .context("validated factory declaration")?(
                self.raw.state,
                abi::BorrowedBytes::new(&payload),
            ))?
        };
        anyhow::ensure!(
            response.len() <= abi::MAX_METADATA_BYTES,
            "declaration exceeds size limit"
        );
        let declaration = match serde_json::from_slice(&response)? {
            drasi_plugin_sdk::wire::DeclareResponse::Declared(declaration) => declaration,
            drasi_plugin_sdk::wire::DeclareResponse::Refused(refusal) => {
                return Err(anyhow::Error::new(refusal))
            }
        };
        self.checked_declaration(declaration, descriptor, &bound_slots)
    }
    /// The Host's checks of a plugin's declaration, which the plugin SDK
    /// made too: consistent with the descriptor and within the kind's lists.
    /// The Host adds what it owns: the bootstrap port facts, `persistence`
    /// of a delivery reaction's `delivery` slot, and the storage service it
    /// uses of each bound slot it serves the plugin from
    /// ([`storage_services`]).
    fn checked_declaration(
        &self,
        mut declaration: drasi_lib::graph::InstanceDeclaration,
        descriptor: &ComponentDescriptor,
        bound_slots: &[String],
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        let claim = delivery_persistence();
        if self.delivery_reaction_mode().is_some() && !declaration.requires.contains(&claim) {
            declaration = declaration.requiring(claim);
        }
        for (slot, claim) in storage_services(&self.metadata) {
            let bound = slot == DELIVERY_SLOT || bound_slots.iter().any(|bound| bound == slot);
            if bound && !declaration.requires.contains(&claim) {
                declaration = declaration.requiring(claim);
            }
        }
        anyhow::ensure!(
            declaration
                .fingerprints
                .as_ref()
                .is_some_and(|fingerprints| {
                    fingerprints.version == self.metadata.fingerprint_version
                }),
            "plugin {} declares no fingerprints of its fingerprint version",
            self.metadata.implementation.name
        );
        self.metadata
            .kind_capabilities
            .admits(&declaration.claims(), &self.metadata.kind_sites())
            .map_err(|defect| {
                anyhow::anyhow!(
                    "kind {} declares a claim outside its lists: {defect}",
                    self.metadata.implementation.name
                )
            })?;
        self.metadata
            .relays_starting_state(&declaration)
            .with_context(|| {
                format!(
                    "kind {} declares a relay it does not project",
                    self.metadata.implementation.name
                )
            })?;
        declaration.relations = self.with_bootstrap_facts(declaration.relations, descriptor)?;
        declaration
            .validate(descriptor)
            .map_err(|reason| anyhow::anyhow!("invalid declaration: {reason}"))?;
        anyhow::ensure!(
            self.delivery_reaction_mode().is_none() || declaration.claims().has_keyed_inputs(),
            "delivery reaction {} must declare the delivery guarantee of its identity-keyed inputs",
            self.metadata.implementation.name
        );
        Ok(declaration)
    }
    /// The Host owns the bootstrap ports it adds to every instance, so it
    /// declares their facts: a source relays its subscribers' sessions to the
    /// provider on its bootstrap input (whose namespace it is) and completes
    /// them as that provider does; a continuous model accepts the initialization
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

/// The slot of a delivery reaction's delivery tracking.
const DELIVERY_SLOT: &str = "delivery";

/// `persistence` of a delivery reaction's `delivery` slot.
fn delivery_persistence() -> drasi_contracts::Claim {
    drasi_contracts::Claim::slot(drasi_contracts::Capability::Persistence, DELIVERY_SLOT)
}

/// The storage service the Host uses of the resource bound to each slot it
/// serves a plugin's declared services from. A plugin never opens a store:
/// it declares a service and the Host does the reading and writing, so the
/// Host states the requirement.
///
/// - `processing` keeps a continuous model's indexes, output and input
///   progress in one commit: `indexedState`.
/// - `state`, `source_progress`, `input_progress` and `delivery` keep values
///   by key (the component's own entries, confirmed and saved positions,
///   the delivery ledger): `keyValueState`.
///
/// `admission` is bound to a journal, not a store; DrasiLib checks the store
/// a journal is kept in.
const SERVICE_STORAGE: [(&str, drasi_contracts::Capability); 5] = [
    ("processing", drasi_contracts::Capability::IndexedState),
    ("state", drasi_contracts::Capability::KeyValueState),
    (
        "source_progress",
        drasi_contracts::Capability::KeyValueState,
    ),
    ("input_progress", drasi_contracts::Capability::KeyValueState),
    (DELIVERY_SLOT, drasi_contracts::Capability::KeyValueState),
];

/// The storage-service requirement of each slot of [`SERVICE_STORAGE`] that
/// `metadata`'s kind has.
fn storage_services(metadata: &FactoryMetadata) -> Vec<(&'static str, drasi_contracts::Claim)> {
    let slots = metadata.slots();
    SERVICE_STORAGE
        .iter()
        .filter(|(slot, _)| slots.contains(slot))
        .map(|(slot, capability)| (*slot, drasi_contracts::Claim::slot(*capability, *slot)))
        .collect()
}
