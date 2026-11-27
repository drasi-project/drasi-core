// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context as _;

use crate::{
    NativeComponent as ComputationComponent, NativeService as ComputationService,
    NativeSink as EnvelopeSink, NativeSource as EnvelopeSource, NativeTransformer as Transformer,
};
use drasi_computation_contracts::{
    BinaryEnvelopeCodec, ComponentRole, ComponentSemanticKind, ConsumerProgressView,
    PluginIdentity, PortDirection, Record, RecordImage, RecordReference, Schema,
    SourceProgressView, WakeupSource,
};
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

mod activation_credentials;
mod bootstrap_coordination;
#[cfg(test)]
mod deletion_tests;
#[cfg(test)]
mod input_binding_tests;
mod lifecycle;
#[cfg(test)]
mod lifecycle_tests;
mod management;
mod output_follow;
mod output_reads;
#[cfg(test)]
mod provider_tests;
mod providers;
#[cfg(test)]
mod query_telemetry_tests;
#[cfg(test)]
mod service_tests;
mod source_schema;
mod update;
#[cfg(test)]
mod update_configuration_tests;
#[cfg(test)]
mod update_metadata_tests;

use lifecycle::{Activation, IndependentGuard, Initialization, Processing, StateAdministration};

use crate::{
    abi::{self, BorrowedBytes, Header, Reply, Status},
    metadata::{FactoryMetadata, PluginMetadata, TARGET},
    transaction::RetainedTransaction,
    transport::{self, Failure},
    wire::{self, CreateRequest, InstanceMetadata},
    ControlSender, NativeControlHandler, NativeTransactionContext, TransactionalComponent,
};

/// Configuration-only factory. `create` must not do I/O or start workers. Both
/// standalone and transactional construction use this same immutable contract.
///
/// Every capability is declared once, in [`Factory::metadata`]: the Host
/// services the factory's components are constructed with are
/// `Capabilities::services`, and update planning is `Capabilities::update_modes`.
/// The factory-level implementations those declarations require
/// ([`Factory::update_planner`], [`Factory::activation_credentials`],
/// [`Factory::bootstrap_coordination`]) must be present exactly when declared;
/// [`PluginDefinition::new`] refuses a library where they differ.
pub trait Factory: Send + Sync + 'static {
    fn metadata(&self) -> FactoryMetadata;
    /// Pure metadata describing every configuration field: its meaning,
    /// defaults and supported values. Every field of the metadata schema must
    /// have a description.
    fn configuration_details(&self) -> crate::ConfigDetails;
    /// The declared capabilities and requirements of the component this
    /// factory would construct from `request`: a plain function of its
    /// configuration, descriptor and the declared capabilities of its bound
    /// resources. No construction, I/O or external state. The Host forwards
    /// the answer unchanged and the graph checks every edge and resource
    /// binding against it.
    fn describe(
        &self,
        request: &crate::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_computation_contracts::ComponentDescription>;
    /// Pure opt-in to implemented evaluator/phase instrumentation, queried only
    /// through telemetry V4. This does not change frozen base factory metadata.
    fn supports_query_instrumentation(&self) -> bool {
        false
    }
    /// The factory planner, present exactly when `Capabilities::update_modes`
    /// is nonempty.
    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        None
    }
    /// Endpoint inspection for activation credentials, present exactly when
    /// `HostServices::activation_credentials` is declared.
    fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
        None
    }
    /// The source/bootstrap coordinator constructor, present exactly when
    /// `HostServices::bootstrap_coordination` is declared.
    fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
        None
    }
    /// The single configuration-only constructor. `services` carries every
    /// Host service bound to this construction together; the SDK binds only
    /// services `Capabilities::services` declares and always binds the
    /// required ones. When `request.update_directive` is set, carry that
    /// accepted reconstruction intent into the new object, or reject it. Do
    /// not silently substitute state deletion, a reset configuration flag or
    /// ordinary initial creation. Actual I/O remains in lifecycle/processing.
    ///
    /// A source whose bootstrap coordinator is bound is constructed by that
    /// coordinator (`NativeSourceBootstrapCoordinator::create_source`) with
    /// the same progress binding, not by this method.
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent>;
}

/// Pure factory planner: assessment of current/proposed configuration for one
/// component. Used for Replace, for unconstructed components and when no
/// instance management exists. Never construct/activate an object, perform I/O
/// or consult mutable external state. Return `Assessment::Unsupported` for
/// changes the factory cannot safely describe. Core separately validates
/// actual data boundaries.
pub trait UpdatePlanner: Send + Sync {
    fn assess(
        &self,
        request: &crate::UpdateRequest,
    ) -> anyhow::Result<crate::lifecycle::Assessment>;
}

/// Pure configuration inspection naming the endpoint activation credentials
/// are acquired for: no provider lookup or network I/O. Must permit omitted
/// literal auth because the Host binds an actual provider.
pub trait ActivationCredentialEndpoint: Send + Sync {
    fn activation_credential_context(
        &self,
        request: &CreateRequest,
    ) -> anyhow::Result<crate::ActivationCredentialContext>;
}

/// Creates a source's bootstrap coordinator from its progress owners.
pub trait SourceBootstrapCoordination: Send + Sync {
    fn create_bootstrap_coordinator(
        &self,
        request: &CreateRequest,
        progress: crate::SourceBootstrapProgress,
    ) -> anyhow::Result<Arc<dyn crate::NativeSourceBootstrapCoordinator>>;
}

/// Every Host service bound to one construction, delivered together. Each is
/// present only when the factory declares it in `Capabilities::services` and
/// the graph bound it; required services (consumer progress, indexed
/// processing) are always present when declared.
#[derive(Default)]
#[non_exhaustive]
pub struct ServiceBindings {
    pub source_progress: Option<crate::NativeSourceProgress>,
    pub consumer_progress: Option<crate::NativeConsumerProgress>,
    pub admission: Option<crate::NativeAdmission>,
    pub output_snapshots: Option<crate::NativeOutputSnapshots>,
    pub processing: Option<crate::NativeProcessing>,
    /// On-demand credentials from the bound identity resource.
    pub credentials: Option<crate::identity::CredentialService>,
    /// Durable component state.
    pub state: Option<crate::ComponentStateService>,
}

impl ServiceBindings {
    /// No bound services.
    pub fn none() -> Self {
        Self::default()
    }
    pub fn with_source_progress(mut self, progress: crate::NativeSourceProgress) -> Self {
        self.source_progress = Some(progress);
        self
    }
    pub fn with_consumer_progress(mut self, progress: crate::NativeConsumerProgress) -> Self {
        self.consumer_progress = Some(progress);
        self
    }
    pub fn with_admission(mut self, admission: crate::NativeAdmission) -> Self {
        self.admission = Some(admission);
        self
    }
    pub fn with_output_snapshots(mut self, snapshots: crate::NativeOutputSnapshots) -> Self {
        self.output_snapshots = Some(snapshots);
        self
    }
    pub fn with_processing(mut self, processing: crate::NativeProcessing) -> Self {
        self.processing = Some(processing);
        self
    }
    pub fn with_credentials(mut self, credentials: crate::identity::CredentialService) -> Self {
        self.credentials = Some(credentials);
        self
    }
    pub fn with_state(mut self, state: crate::ComponentStateService) -> Self {
        self.state = Some(state);
        self
    }
    /// The declared services this binding set uses.
    fn check(
        &self,
        services: &crate::HostServices,
        indexed_processing: bool,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.source_progress.is_none() || services.source_progress,
            "native factory does not declare source progress"
        );
        anyhow::ensure!(
            self.admission.is_none() || services.source_admission,
            "native factory does not declare source admission"
        );
        anyhow::ensure!(
            self.output_snapshots.is_none() || services.output_snapshot_reads,
            "native factory does not declare output snapshot reads"
        );
        anyhow::ensure!(
            self.credentials.is_none() || services.credentials,
            "native factory does not declare on-demand credentials"
        );
        anyhow::ensure!(
            self.state.is_none() || services.component_state,
            "native factory does not declare component state"
        );
        anyhow::ensure!(
            self.consumer_progress.is_some() == services.consumer_progress,
            "native producer requires exactly its declared consumer progress binding"
        );
        anyhow::ensure!(
            self.processing.is_some() == indexed_processing,
            "native transformer requires exactly its declared indexed processing binding"
        );
        Ok(())
    }
}

pub enum Component {
    Source(Box<dyn EnvelopeSource>),
    Transformer(Box<dyn Transformer>),
    Transactional(Box<dyn TransactionalComponent>),
    Sink(Box<dyn EnvelopeSink>),
    Consumer(Box<dyn crate::NativeConsumer>),
    TransactionalConsumer(Box<dyn crate::NativeTransactionalConsumer>),
    Service(Box<dyn ComputationService>),
}
impl Component {
    fn base(&self) -> &dyn ComputationComponent {
        match self {
            Self::Source(value) => value.as_ref(),
            Self::Transformer(value) => value.as_ref(),
            Self::Transactional(value) => value.as_ref(),
            Self::Sink(value) => value.as_ref(),
            Self::Consumer(value) => value.as_ref(),
            Self::TransactionalConsumer(value) => value.as_ref(),
            Self::Service(value) => value.as_ref(),
        }
    }
    fn base_mut(&mut self) -> &mut dyn ComputationComponent {
        match self {
            Self::Source(value) => value.as_mut(),
            Self::Transformer(value) => value.as_mut(),
            Self::Transactional(value) => value.as_mut(),
            Self::Sink(value) => value.as_mut(),
            Self::Consumer(value) => value.as_mut(),
            Self::TransactionalConsumer(value) => value.as_mut(),
            Self::Service(value) => value.as_mut(),
        }
    }
    fn transformer(&self) -> Option<&dyn Transformer> {
        match self {
            Self::Transformer(value) => Some(value.as_ref()),
            Self::Transactional(value) => Some(value.as_ref()),
            _ => None,
        }
    }
    fn transformer_mut(&mut self) -> anyhow::Result<&mut dyn Transformer> {
        match self {
            Self::Transformer(value) => Ok(value.as_mut()),
            Self::Transactional(value) => Ok(value.as_mut()),
            _ => anyhow::bail!("component is not a native transformer"),
        }
    }
}

pub struct CreatedComponent {
    pub component: Component,
    pub control_handler: Option<Arc<dyn NativeControlHandler>>,
}
impl From<Component> for CreatedComponent {
    fn from(component: Component) -> Self {
        Self {
            component,
            control_handler: None,
        }
    }
}

pub struct PluginDefinition {
    metadata: PluginMetadata,
    factories: Vec<Arc<dyn Factory>>,
    schemas: Vec<Arc<Schema>>,
    bootstrap_factories: Vec<Arc<dyn crate::BootstrapFactory>>,
    bootstrap_metadata: Vec<crate::BootstrapFactoryMetadata>,
    providers: Vec<crate::providers::ProviderFactory>,
    provider_metadata: Vec<crate::metadata::ProviderFactoryMetadata>,
    configurations: crate::configuration::ConfigurationMetadata,
    io_workers: Option<std::num::NonZeroUsize>,
    info: crate::info::PluginInfo,
}
impl PluginDefinition {
    pub fn new(
        id: impl Into<Arc<str>>,
        version: impl Into<Arc<str>>,
        factories: Vec<Arc<dyn Factory>>,
        schemas: Vec<Arc<Schema>>,
    ) -> anyhow::Result<Self> {
        Self::new_with_bootstrap(id, version, factories, Vec::new(), schemas)
    }

    /// Construct a complete library, including bootstrap-only libraries without
    /// a dummy processing component.
    pub fn new_with_bootstrap(
        id: impl Into<Arc<str>>,
        version: impl Into<Arc<str>>,
        factories: Vec<Arc<dyn Factory>>,
        bootstrap_factories: Vec<Arc<dyn crate::BootstrapFactory>>,
        schemas: Vec<Arc<Schema>>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !factories.is_empty() || !bootstrap_factories.is_empty(),
            "native plugin has no component or bootstrap factories"
        );
        Self::build(id, version, factories, schemas)?.with_bootstrap_factories(bootstrap_factories)
    }

    /// Construct a library that only publishes provider factories (secret
    /// stores, identity providers or in-process index providers).
    pub fn new_with_providers(
        id: impl Into<Arc<str>>,
        version: impl Into<Arc<str>>,
        providers: Vec<crate::providers::ProviderFactory>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !providers.is_empty(),
            "native plugin has no component, bootstrap or provider factories"
        );
        Self::build(id, version, Vec::new(), Vec::new())?.with_providers(providers)
    }

    fn build(
        id: impl Into<Arc<str>>,
        version: impl Into<Arc<str>>,
        factories: Vec<Arc<dyn Factory>>,
        schemas: Vec<Arc<Schema>>,
    ) -> anyhow::Result<Self> {
        let plugin = PluginIdentity {
            id: id.into(),
            version: version.into(),
        };
        let metadata = PluginMetadata {
            abi_version: abi::ABI_VERSION.into(),
            wire_version: abi::WIRE_VERSION,
            factories: factories
                .iter()
                .map(|factory| -> anyhow::Result<_> {
                    let mut metadata = factory.metadata();
                    anyhow::ensure!(
                        metadata
                            .implementation
                            .plugin
                            .as_ref()
                            .is_none_or(|value| value == &plugin),
                        "native factory declared conflicting plugin provenance"
                    );
                    metadata.implementation.plugin = Some(plugin.clone());
                    Ok(metadata)
                })
                .collect::<anyhow::Result<_>>()?,
            plugin,
            schemas: schemas
                .iter()
                .map(|schema| schema.descriptor().clone())
                .collect(),
        };
        metadata.validate()?;
        for (factory, metadata) in factories.iter().zip(&metadata.factories) {
            validate_declared_implementations(factory.as_ref(), metadata).with_context(|| {
                format!(
                    "native factory {} is inconsistent with its declaration",
                    metadata.implementation.name
                )
            })?;
        }
        let configurations = crate::configuration::ConfigurationMetadata {
            version: abi::configuration::VERSION,
            factories: factories
                .iter()
                .zip(&metadata.factories)
                .map(|(factory, metadata)| -> anyhow::Result<_> {
                    let details = factory.configuration_details();
                    if let Some(field) = details.undescribed_field(&metadata.configuration) {
                        anyhow::bail!(
                            "native factory {} does not describe configuration field {field}",
                            metadata.implementation.name
                        );
                    }
                    Ok(crate::configuration::FactoryConfiguration {
                        implementation: metadata.implementation.clone(),
                        details,
                    })
                })
                .collect::<anyhow::Result<_>>()?,
        };
        configurations.validate(&metadata)?;
        Ok(Self {
            metadata,
            factories,
            schemas,
            bootstrap_factories: Vec::new(),
            bootstrap_metadata: Vec::new(),
            providers: Vec::new(),
            provider_metadata: Vec::new(),
            configurations,
            io_workers: None,
            info: crate::info::PluginInfo::default(),
        })
    }
    pub fn with_bootstrap_factories(
        mut self,
        factories: Vec<Arc<dyn crate::BootstrapFactory>>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !self.factories.is_empty() || !factories.is_empty() || !self.providers.is_empty(),
            "native plugin has no component or bootstrap factories"
        );
        let mut identities = std::collections::BTreeSet::new();
        let metadata = factories
            .iter()
            .map(|factory| {
                let mut metadata = factory.metadata();
                anyhow::ensure!(
                    metadata
                        .implementation
                        .plugin
                        .as_ref()
                        .is_none_or(|p| p == &self.metadata.plugin),
                    "bootstrap factory declared conflicting plugin provenance"
                );
                metadata.implementation.plugin = Some(self.metadata.plugin.clone());
                metadata.validate(&self.metadata.plugin)?;
                anyhow::ensure!(
                    identities.insert((
                        metadata.implementation.name.clone(),
                        metadata.implementation.version.clone()
                    )),
                    "duplicate bootstrap factory"
                );
                Ok(metadata)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        crate::bootstrap::encode(&metadata)?;
        self.bootstrap_factories = factories;
        self.bootstrap_metadata = metadata;
        Ok(self)
    }

    /// Publish provider factories, replacing any published before. Each
    /// declaration is validated with this plugin's provenance; identities are
    /// unique within the plugin.
    pub fn with_providers(
        mut self,
        providers: Vec<crate::providers::ProviderFactory>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !self.factories.is_empty()
                || !self.bootstrap_factories.is_empty()
                || !providers.is_empty(),
            "native plugin has no component, bootstrap or provider factories"
        );
        let mut identities = std::collections::BTreeSet::new();
        let metadata = providers
            .iter()
            .map(|provider| {
                let mut metadata = provider.metadata();
                anyhow::ensure!(
                    metadata.category == provider.category(),
                    "provider factory {} declares category {} but implements {}",
                    metadata.implementation.name,
                    metadata.category,
                    provider.category()
                );
                anyhow::ensure!(
                    metadata
                        .implementation
                        .plugin
                        .as_ref()
                        .is_none_or(|p| p == &self.metadata.plugin),
                    "provider factory declared conflicting plugin provenance"
                );
                metadata.implementation.plugin = Some(self.metadata.plugin.clone());
                metadata.validate(&self.metadata.plugin).with_context(|| {
                    format!("invalid provider factory {}", metadata.implementation.name)
                })?;
                anyhow::ensure!(
                    identities.insert((
                        metadata.implementation.name.clone(),
                        metadata.implementation.version.clone()
                    )),
                    "duplicate provider factory {}",
                    metadata.implementation.name
                );
                Ok(metadata)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        crate::providers::encode_metadata(&metadata)?;
        self.providers = providers;
        self.provider_metadata = metadata;
        Ok(self)
    }

    /// Request this many worker threads for the plugin's own I/O runtime
    /// (default [`crate::io_runtime::DEFAULT_IO_WORKERS`]). The
    /// `DRASI_PLUGIN_WORKERS` variables override it; see [`crate::io_runtime`].
    /// Refuses more than [`crate::io_runtime::MAX_IO_WORKERS`].
    pub fn with_io_workers(mut self, workers: std::num::NonZeroUsize) -> anyhow::Result<Self> {
        anyhow::ensure!(
            workers.get() <= crate::io_runtime::MAX_IO_WORKERS,
            "plugin requests {workers} I/O workers; at most {} are supported",
            crate::io_runtime::MAX_IO_WORKERS
        );
        self.io_workers = Some(workers);
        Ok(self)
    }

    /// The plugin's identity and component factory declarations.
    pub fn metadata(&self) -> &PluginMetadata {
        &self.metadata
    }

    /// The published provider declarations, in registration order.
    pub fn provider_metadata(&self) -> &[crate::metadata::ProviderFactoryMetadata] {
        &self.provider_metadata
    }

    /// The presentation and build provenance published through the optional
    /// `info-v1` extension.
    pub fn info(&self) -> &crate::info::PluginInfo {
        &self.info
    }

    /// Set the plugin's presentation (display name, description, icon).
    pub fn with_presentation(
        mut self,
        presentation: crate::info::Presentation,
    ) -> anyhow::Result<Self> {
        presentation.validate()?;
        self.info.presentation = Some(presentation);
        Ok(self)
    }

    /// Set or replace the presentation of one declared component, bootstrap or
    /// provider factory, selected by its unambiguous implementation name or
    /// its implementation identity. Declare the factory first.
    pub fn with_factory_presentation(
        mut self,
        factory: impl Into<crate::info::FactoryReference>,
        presentation: crate::info::Presentation,
    ) -> anyhow::Result<Self> {
        presentation.validate()?;
        let implementation = factory.into().resolve(self.declared_implementations())?;
        self.info
            .set_factory_presentation(implementation, presentation);
        Ok(self)
    }

    /// Replace the build provenance (by default, the SDK build's own).
    pub fn with_build_info(mut self, build: crate::info::BuildInfo) -> anyhow::Result<Self> {
        build.validate()?;
        self.info.build = build;
        Ok(self)
    }

    /// Every declared component, bootstrap and provider factory identity.
    fn declared_implementations(
        &self,
    ) -> impl Iterator<Item = &drasi_computation_contracts::ImplementationIdentity> {
        self.metadata
            .factories
            .iter()
            .map(|factory| &factory.implementation)
            .chain(
                self.bootstrap_metadata
                    .iter()
                    .map(|factory| &factory.implementation),
            )
            .chain(
                self.provider_metadata
                    .iter()
                    .map(|factory| &factory.implementation),
            )
    }

    /// Whether the definition publishes nothing that crosses the ABI.
    pub fn is_empty(&self) -> bool {
        self.factories.is_empty()
            && self.bootstrap_factories.is_empty()
            && self.providers.is_empty()
    }

    /// Take out the in-process index providers, with their declarations, so a
    /// Host can link them directly; the rest of the definition stays
    /// exportable. Hosts call this before `ExportedPlugin::new`.
    #[cfg(feature = "indexes")]
    pub fn split_index_providers(
        &mut self,
    ) -> Vec<(
        crate::metadata::ProviderFactoryMetadata,
        Arc<dyn crate::providers::IndexProviderFactory>,
    )> {
        let mut indexes = Vec::new();
        let mut providers = Vec::new();
        let mut metadata = Vec::new();
        for (provider, declaration) in std::mem::take(&mut self.providers)
            .into_iter()
            .zip(std::mem::take(&mut self.provider_metadata))
        {
            match provider {
                crate::providers::ProviderFactory::Indexes(factory) => {
                    indexes.push((declaration, factory))
                }
                provider => {
                    providers.push(provider);
                    metadata.push(declaration);
                }
            }
        }
        self.providers = providers;
        self.provider_metadata = metadata;
        // Index presentations stay with the definition's info, which the Host
        // reads before splitting; the exported manifest names only exports.
        self.info.factories.retain(|factory| {
            indexes
                .iter()
                .all(|(declaration, _)| declaration.implementation != factory.implementation)
        });
        indexes
    }
}

/// The factory-level implementations a declaration requires must be present
/// exactly when declared, so a library claiming a capability it does not
/// implement is refused when it is defined, not at first construction.
fn validate_declared_implementations(
    factory: &dyn Factory,
    metadata: &FactoryMetadata,
) -> anyhow::Result<()> {
    let capabilities = &metadata.capabilities;
    let services = &capabilities.services;
    for (name, declared, implemented) in [
        (
            "update planning (update_modes)",
            !capabilities.update_modes.is_empty(),
            factory.update_planner().is_some(),
        ),
        (
            "activation credentials",
            services.activation_credentials,
            factory.activation_credentials().is_some(),
        ),
        (
            "bootstrap coordination",
            services.bootstrap_coordination,
            factory.bootstrap_coordination().is_some(),
        ),
    ] {
        anyhow::ensure!(
            declared == implemented,
            "{name} is {} but its implementation is {}",
            if declared { "declared" } else { "not declared" },
            if implemented { "present" } else { "missing" }
        );
    }
    Ok(())
}

struct PluginState {
    definition: PluginDefinition,
    codec: Arc<BinaryEnvelopeCodec>,
    io: Arc<crate::io_runtime::PluginIo>,
}

/// Immutable export backing. Keep it alive while metadata pointers or plugin
/// handles are in use; `export_computation_plugin!` pins it for process lifetime.
pub struct ExportedPlugin {
    metadata: abi::Metadata,
    _manifest: Box<[u8]>,
    configuration: abi::configuration::ConfigurationMetadataV1,
    _configuration_manifest: Box<[u8]>,
    info: abi::info::PluginInfoV1,
    _info_manifest: Box<[u8]>,
    state: Arc<PluginState>,
}
// Metadata borrows immutable allocations owned by this object/static TARGET.
unsafe impl Send for ExportedPlugin {}
unsafe impl Sync for ExportedPlugin {}
impl ExportedPlugin {
    pub fn new(definition: PluginDefinition) -> anyhow::Result<Self> {
        definition.metadata.validate()?;
        anyhow::ensure!(
            definition
                .provider_metadata
                .iter()
                .all(|provider| provider.category.abi_category().is_some()),
            "index providers are static-only; register the plugin in process"
        );
        let manifest = serde_json::to_vec(&definition.metadata)?.into_boxed_slice();
        anyhow::ensure!(
            manifest.len() <= abi::MAX_METADATA_BYTES,
            "native metadata exceeds size limit"
        );
        let codec = Arc::new(wire::codec(&definition.schemas)?);
        definition.configurations.validate(&definition.metadata)?;
        let configuration_manifest =
            serde_json::to_vec(&definition.configurations)?.into_boxed_slice();
        anyhow::ensure!(
            configuration_manifest.len() <= abi::MAX_METADATA_BYTES,
            "native configuration descriptions exceed size limit"
        );
        definition
            .info
            .validate_factories(definition.declared_implementations())?;
        let info_manifest = definition.info.encode()?.into_boxed_slice();
        Ok(Self {
            metadata: abi::Metadata {
                header: Header::new::<abi::Metadata>(),
                target: BorrowedBytes::new(TARGET.as_bytes()),
                manifest: BorrowedBytes::new(&manifest),
            },
            _manifest: manifest,
            configuration: abi::configuration::ConfigurationMetadataV1 {
                header: Header::new::<abi::configuration::ConfigurationMetadataV1>(),
                version: abi::configuration::VERSION,
                reserved: 0,
                manifest: BorrowedBytes::new(&configuration_manifest),
            },
            _configuration_manifest: configuration_manifest,
            info: abi::info::PluginInfoV1 {
                header: Header::new::<abi::info::PluginInfoV1>(),
                version: abi::info::VERSION,
                reserved: 0,
                manifest: BorrowedBytes::new(&info_manifest),
            },
            _info_manifest: info_manifest,
            state: Arc::new(PluginState {
                io: Arc::new(crate::io_runtime::PluginIo::new(
                    definition.metadata.plugin.id.clone(),
                    crate::io_runtime::resolve_io_workers(
                        &definition.metadata.plugin.id,
                        definition.io_workers,
                        |name| std::env::var_os(name),
                    ),
                )),
                definition,
                codec,
            }),
        })
    }
    /// The worker threads of this plugin's I/O runtime, as resolved when it
    /// was exported; see [`crate::io_runtime`].
    pub fn io_workers(&self) -> std::num::NonZeroUsize {
        self.state.io.workers()
    }
    pub fn metadata(&self) -> *const abi::Metadata {
        &self.metadata
    }
    pub fn configuration(&self) -> *const abi::configuration::ConfigurationMetadataV1 {
        &self.configuration
    }
    /// The optional presentation and build provenance (`info-v1`).
    pub fn info(&self) -> *const abi::info::PluginInfoV1 {
        &self.info
    }
    pub fn batching(&self) -> *const abi::batching::PluginBatchingV1 {
        &PLUGIN_BATCHING
    }
    pub fn telemetry(&self) -> *const abi::telemetry::PluginTelemetryV1 {
        &PLUGIN_TELEMETRY
    }
    pub fn telemetry_v2(&self) -> *const abi::telemetry::PluginTelemetryV2 {
        &PLUGIN_TELEMETRY_V2
    }
    pub fn telemetry_v3(&self) -> *const abi::telemetry::PluginTelemetryV3 {
        &PLUGIN_TELEMETRY_V3
    }
    pub fn telemetry_v4(&self) -> *const abi::telemetry::PluginTelemetryV4 {
        &PLUGIN_TELEMETRY_V4
    }
    pub fn recovery(&self) -> *const abi::recovery::PluginRecoveryV1 {
        &PLUGIN_RECOVERY
    }
    pub fn consumer_progress(&self) -> *const abi::consumer_progress::PluginConsumerProgressV1 {
        &PLUGIN_CONSUMER_PROGRESS
    }
    pub fn source_schema(&self) -> *const abi::source_schema::PluginSourceSchemaV1 {
        &source_schema::EXTENSION
    }
    pub fn output_reads(&self) -> *const abi::output_reads::PluginOutputReadsV2 {
        &output_reads::EXTENSION
    }
    pub fn output_follow(&self) -> *const abi::output_follow::PluginOutputFollowV2 {
        &output_follow::EXTENSION
    }
    pub fn management(&self) -> *const abi::management::PluginManagementV1 {
        &management::MANAGEMENT_V1
    }
    pub fn activation_credentials(
        &self,
    ) -> *const abi::activation_credentials::PluginActivationCredentialsV1 {
        &activation_credentials::EXTENSION
    }
    pub fn bootstrap_coordination(
        &self,
    ) -> *const abi::bootstrap_coordination::PluginBootstrapCoordinationV1 {
        &bootstrap_coordination::EXTENSION
    }
    pub fn bootstrap(&self) -> *const abi::bootstrap::PluginBootstrapV1 {
        &PLUGIN_BOOTSTRAP
    }
    pub fn consumer(&self) -> *const abi::consumer::PluginConsumerV1 {
        &PLUGIN_CONSUMER
    }
    pub fn providers(&self) -> *const abi::providers::PluginProvidersV1 {
        &providers::EXTENSION
    }
    /// # Safety
    /// out must be a writable, unowned PluginHandle. The caller must release the
    /// returned handle only via its producer-side release callback.
    pub unsafe fn entry(&self, out: *mut abi::PluginHandle) -> Result<(), Failure> {
        require_output(out)?;
        unsafe {
            transport::write_out(
                out,
                abi::PluginHandle {
                    state: Box::into_raw(Box::new(self.state.clone())).cast(),
                    vtable: &PLUGIN_VTABLE,
                },
            )
        }
    }
}

fn require_output<T>(out: *mut T) -> Result<(), Failure> {
    if out.is_null() {
        Err(Failure::protocol("null native output pointer"))
    } else {
        Ok(())
    }
}
unsafe fn state_ref<'a, T>(state: *mut c_void) -> Result<&'a T, Failure> {
    if state.is_null() {
        return Err(Failure::protocol("null native handle"));
    }
    Ok(unsafe { &*state.cast::<T>() })
}
unsafe fn copy_input(input: BorrowedBytes) -> Result<Vec<u8>, Failure> {
    // begin returns before its operation runs; the caller's borrow ends there.
    Ok(unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec())
}

static PLUGIN_VTABLE: abi::PluginVTable = abi::PluginVTable {
    header: Header::new::<abi::PluginVTable>(),
    release: Some(release_plugin),
    factory: Some(get_factory),
    validate_record: Some(validate_record),
};

static PLUGIN_TELEMETRY: abi::telemetry::PluginTelemetryV1 = abi::telemetry::PluginTelemetryV1 {
    header: Header::new::<abi::telemetry::PluginTelemetryV1>(),
    version: abi::telemetry::VERSION,
    capabilities: abi::telemetry::CONTEXT,
    reserved: 0,
    begin: Some(begin_context),
    begin_consumer: Some(begin_consumer_context),
};

static PLUGIN_TELEMETRY_V2: abi::telemetry::PluginTelemetryV2 = abi::telemetry::PluginTelemetryV2 {
    header: Header::new::<abi::telemetry::PluginTelemetryV2>(),
    version: abi::telemetry::VERSION_V2,
    capabilities: abi::telemetry::ALL,
    reserved: 0,
    begin: Some(begin_context),
    begin_consumer: Some(begin_consumer_context),
    with_scope: Some(crate::telemetry_bridge::with_scope),
};

static PLUGIN_BATCHING: abi::batching::PluginBatchingV1 = abi::batching::PluginBatchingV1 {
    header: Header::new::<abi::batching::PluginBatchingV1>(),
    version: abi::batching::VERSION,
    reserved: 0,
    policy: Some(batching_policy),
};

unsafe extern "C" fn batching_policy(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if instance.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        if !instance.batching {
            return Err(Failure::new(
                abi::status::UNSUPPORTED,
                "sink batching not declared",
            ));
        }
        let component = instance.component.try_lock().map_err(|_| {
            Failure::new(
                abi::status::BUSY,
                "batch policy requires an operation boundary",
            )
        })?;
        let Component::Sink(sink) = &*component else {
            return Err(Failure::protocol("batching requires an ordinary sink"));
        };
        let policy =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink.batching())) {
                Ok(policy) => policy.map_err(Failure::from)?,
                Err(_) => {
                    instance.damaged.quarantine();
                    return Err(Failure::panicked());
                }
            };
        if let Some(policy) = policy {
            policy.validate().map_err(Failure::from)?;
        }
        wire::encode(&policy).map_err(Failure::from)
    })
}

static PLUGIN_RECOVERY: abi::recovery::PluginRecoveryV1 = abi::recovery::PluginRecoveryV1 {
    header: Header::new::<abi::recovery::PluginRecoveryV1>(),
    version: abi::recovery::VERSION,
    reserved: 0,
    inspect: Some(inspect_recovery),
};

static PLUGIN_CONSUMER_PROGRESS: abi::consumer_progress::PluginConsumerProgressV1 =
    abi::consumer_progress::PluginConsumerProgressV1 {
        header: Header::new::<abi::consumer_progress::PluginConsumerProgressV1>(),
        version: abi::consumer_progress::VERSION,
        reserved: 0,
        inspect: Some(inspect_consumer_progress),
        position_policy: Some(input_position_policy),
    };

static PLUGIN_BOOTSTRAP: abi::bootstrap::PluginBootstrapV1 = abi::bootstrap::PluginBootstrapV1 {
    header: Header::new::<abi::bootstrap::PluginBootstrapV1>(),
    version: abi::bootstrap::VERSION,
    reserved: 0,
    factories: Some(bootstrap_factories),
    describe: Some(describe_bootstrap),
    create: Some(create_bootstrap),
};

static PLUGIN_CONSUMER: abi::consumer::PluginConsumerV1 = abi::consumer::PluginConsumerV1 {
    header: Header::new::<abi::consumer::PluginConsumerV1>(),
    version: abi::consumer::VERSION,
    reserved: 0,
    inspect: Some(inspect_consumer),
    begin: Some(begin_consumer),
    end_batch: Some(end_consumer_batch),
};
unsafe extern "C" fn inspect_consumer(raw: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(raw)? };
        wire::encode(&crate::consumer::FactoryConsumer {
            version: abi::consumer::VERSION,
            mode: instance.consumer.as_ref().map(|state| state.mode),
        })
        .map_err(Failure::from)
    })
}
unsafe extern "C" fn end_consumer_batch(raw: *mut c_void, generation: u64) -> Status {
    transport::status_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(raw)? };
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(abi::status::BUSY, "native consumer operation still active")
            })?;
        let _guard = BusyGuard(instance.clone());
        instance
            .consumer
            .as_ref()
            .ok_or_else(|| Failure::protocol("consumer service not bound"))?
            .end_batch(generation)
            .map_err(Failure::from)
    })
}
unsafe extern "C" fn begin_consumer(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    unsafe { begin_consumer_operation(raw, code, input, transaction, out, None) }
}

unsafe extern "C" fn begin_consumer_context(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    transport::status_boundary(|| {
        let request = crate::telemetry_transport::decode_request(unsafe {
            transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)?
        })
        .map_err(|error| Failure::protocol(error.to_string()))?;
        unsafe {
            transport::take_status(begin_consumer_operation(
                raw,
                code,
                BorrowedBytes::new(&request.payload),
                transaction,
                out,
                Some(request.contexts),
            ))
        }
    })
}

unsafe fn begin_consumer_operation(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
    contexts: Option<crate::telemetry_transport::OperationContexts>,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        let instance = unsafe { state_ref::<Arc<Instance>>(raw)? }.clone();
        let scope = contexts
            .as_ref()
            .map(|contexts| {
                instance
                    .execution_scope
                    .with_context(contexts.operation.clone())
            })
            .or_else(|| Some(instance.execution_scope.with_context(Default::default())));
        if let Some(contexts) = &contexts {
            contexts
                .require_inputs(usize::from(code == abi::consumer::BEGIN_BATCH))
                .map_err(Failure::from)?;
        }
        let contextual = contexts.is_some();
        if instance.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        let state = instance
            .consumer
            .as_ref()
            .ok_or_else(|| Failure::protocol("consumer service not bound"))?;
        instance.administration.check_processing()?;
        if !instance.running.load(Ordering::Acquire)
            || !(abi::consumer::BEGIN_BATCH..=abi::consumer::HANDLE).contains(&code)
            || (!transaction.is_null()
                && (code != abi::consumer::HANDLE
                    || state.mode != crate::ConsumerMode::Transactional))
            || (code == abi::consumer::HANDLE
                && state.mode == crate::ConsumerMode::Transactional
                && transaction.is_null())
        {
            return Err(Failure::protocol(
                "invalid native consumer operation or transaction",
            ));
        }
        let limit = if code == abi::consumer::BEGIN_BATCH {
            abi::MAX_MESSAGE_BYTES
        } else {
            abi::consumer::MAX_CONTROL_BYTES
        };
        let input = unsafe { transport::borrowed_bytes(input, limit)? }.to_vec();
        let transaction = if transaction.is_null() {
            None
        } else {
            Some(unsafe { RetainedTransaction::new(transaction)? })
        };
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(
                    abi::status::BUSY,
                    "native consumer operation already active",
                )
            })?;
        let guard = BusyGuard(instance.clone());
        let runtime = instance.factory_state.plugin.io.runtime()?;
        let damaged = instance.damaged.clone();
        let operation = crate::telemetry_transport::export_operation(
            async move {
                let _guard = guard;
                let state = instance.consumer.as_ref().expect("validated");
                state.check_ready()?;
                instance.administration.check_processing()?;
                if !instance.running.load(Ordering::Acquire) {
                    return Err(Failure::closed());
                }
                let payload = state
                    .run(async {
                        if code == abi::consumer::BEGIN_BATCH {
                            let guarantee = match &*instance.component.lock().await {
                                Component::Consumer(handler) => handler.delivery_guarantee(),
                                _ => drasi_computation_contracts::DeliveryGuarantee::ExactlyOnce,
                            };
                            return state
                                .begin_batch(
                                    &input,
                                    &instance.codec,
                                    &instance.metadata.descriptor,
                                    guarantee,
                                    crate::telemetry_transport::input_context(
                                        contexts.as_ref(),
                                        0,
                                        1,
                                    )?,
                                )
                                .map_err(Failure::from);
                        }
                        let context = transaction.as_ref().map(|transaction| {
                            NativeTransactionContext::new(
                                instance.metadata.descriptor.id(),
                                transaction,
                                &instance.codec,
                            )
                        });
                        let mut component = instance.component.lock().await;
                        state.handle(&mut component, &input, context.as_ref()).await
                    })
                    .await?;
                crate::telemetry_transport::encode_reply(payload, &[], contextual)
                    .map_err(Failure::from)
            },
            Some(runtime),
            damaged,
            false,
            scope,
        );
        unsafe { transport::write_out(out, operation) }
    })
}

unsafe extern "C" fn bootstrap_factories(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        crate::bootstrap::encode(&state.definition.bootstrap_metadata).map_err(Failure::from)
    })
}
/// The factory's declared output for one configuration, validated against
/// its metadata before the host sees it.
pub(crate) fn bootstrap_description(
    factory: &dyn crate::BootstrapFactory,
    metadata: &crate::BootstrapFactoryMetadata,
    configuration: &serde_json::Value,
) -> anyhow::Result<crate::BootstrapOutputDescription> {
    metadata.configuration.validate(configuration)?;
    let description = factory.describe(configuration)?;
    metadata.validate_description(&description)?;
    Ok(description)
}

unsafe extern "C" fn describe_bootstrap(
    state: *mut c_void,
    index: u32,
    input: BorrowedBytes,
) -> Reply {
    transport::reply_boundary(|| {
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        let metadata = state
            .definition
            .bootstrap_metadata
            .get(index as usize)
            .ok_or_else(|| Failure::protocol("unknown native bootstrap factory"))?;
        let configuration: serde_json::Value = crate::bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        let description = bootstrap_description(
            state.definition.bootstrap_factories[index as usize].as_ref(),
            metadata,
            &configuration,
        )
        .map_err(Failure::from)?;
        crate::bootstrap::encode(&description).map_err(Failure::from)
    })
}

unsafe extern "C" fn create_bootstrap(
    state: *mut c_void,
    index: u32,
    input: BorrowedBytes,
    progress: *const abi::recovery::SourceProgressV1,
    out: *mut abi::bootstrap::BootstrapHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        let state = unsafe { state_ref::<Arc<PluginState>>(state)? };
        let metadata = state
            .definition
            .bootstrap_metadata
            .get(index as usize)
            .ok_or_else(|| Failure::protocol("unknown native bootstrap factory"))?;
        let crate::BootstrapCreateRequest { request, session } = crate::bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        metadata.validate_request(&request).map_err(Failure::from)?;
        session.validate().map_err(Failure::from)?;
        if metadata.pairing.is_some() {
            return Err(Failure::protocol(
                "bootstrap factory requires its actual source pairing",
            ));
        }
        let factory = state.definition.bootstrap_factories[index as usize].as_ref();
        let description = bootstrap_description(factory, metadata, &request.configuration)
            .map_err(Failure::from)?;
        if description.namespace == crate::ElementNamespace::ServedSource
            && session.served.is_none()
        {
            return Err(Failure::protocol(
                "bootstrap provider serves a source's namespace but no served source was bound",
            ));
        }
        if metadata.source_progress == progress.is_null() {
            return Err(Failure::protocol(
                "native bootstrap source progress binding mismatch",
            ));
        }
        let progress = if progress.is_null() {
            None
        } else {
            let progress = unsafe { crate::NativeSourceProgress::from_borrowed(progress) }
                .map_err(Failure::from)?;
            let scope = request
                .scope
                .as_ref()
                .ok_or_else(|| Failure::protocol("bootstrap progress requires graph scope"))?;
            if progress.reader().graph_id() != scope.graph_id {
                return Err(Failure::protocol("bootstrap progress graph scope mismatch"));
            }
            Some(progress)
        };
        let reader = progress.as_ref().map(crate::NativeSourceProgress::reader);
        let provider = factory
            .create(&request, &session, progress)
            .map_err(Failure::from)?;
        if provider.completion() != description.completion {
            return Err(Failure::protocol(
                "bootstrap provider does not have its declared completion kind",
            ));
        }
        let declared = provider.recovery_reader();
        if !match (&reader, &declared) {
            (None, None) => true,
            (Some(expected), Some(actual)) => expected.same_owner(actual),
            _ => false,
        } {
            return Err(Failure::protocol(
                "bootstrap did not preserve its bound progress reader",
            ));
        }
        unsafe {
            transport::write_out(
                out,
                crate::bootstrap::export_provider(
                    provider,
                    state.codec.clone(),
                    reader,
                    state.io.clone(),
                ),
            )
        }
    })
}

unsafe extern "C" fn release_plugin(state: *mut c_void) {
    transport::drop_boundary(|| unsafe { drop(Box::from_raw(state.cast::<Arc<PluginState>>())) });
}
struct FactoryState {
    plugin: Arc<PluginState>,
    index: usize,
}

fn factory_configuration_details(state: &FactoryState) -> Option<&crate::ConfigDetails> {
    let metadata = &state.plugin.definition.metadata.factories[state.index];
    state
        .plugin
        .definition
        .configurations
        .factories
        .iter()
        .find(|configuration| configuration.implementation == metadata.implementation)
        .map(|configuration| &configuration.details)
}

fn validate_create_request(state: &FactoryState, request: &CreateRequest) -> anyhow::Result<()> {
    let metadata = &state.plugin.definition.metadata.factories[state.index];
    anyhow::ensure!(
        !request.activation_credentials_bound
            || metadata.capabilities.services.activation_credentials,
        "native factory does not declare activation credentials"
    );
    if let Some(directive) = &request.update_directive {
        directive.validate()?;
        anyhow::ensure!(
            metadata
                .capabilities
                .update_modes
                .contains(&crate::ComponentUpdateMode::Recreate),
            "native factory does not declare reconstruction update support"
        );
    }
    anyhow::ensure!(
        request.implementation == metadata.implementation
            && request.configuration_version == metadata.configuration_version,
        "native implementation/configuration version mismatch"
    );
    metadata.configuration.validate(&request.configuration)?;
    if let Some(details) = factory_configuration_details(state) {
        details.validate(&request.configuration)?;
    }
    Ok(())
}
unsafe extern "C" fn get_factory(
    state: *mut c_void,
    index: u32,
    out: *mut abi::FactoryHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        let plugin = unsafe { state_ref::<Arc<PluginState>>(state)? };
        if index as usize >= plugin.definition.factories.len() {
            return Err(Failure::new(
                abi::status::INVALID_ARGUMENT,
                "unknown native factory index",
            ));
        }
        unsafe {
            transport::write_out(
                out,
                abi::FactoryHandle {
                    state: Box::into_raw(Box::new(FactoryState {
                        plugin: plugin.clone(),
                        index: index as usize,
                    }))
                    .cast(),
                    vtable: &FACTORY_VTABLE,
                },
            )
        }
    })
}
unsafe extern "C" fn validate_record(state: *mut c_void, input: BorrowedBytes) -> Status {
    transport::status_boundary(|| {
        let plugin = unsafe { state_ref::<Arc<PluginState>>(state)? };
        let request: wire::RecordValidation =
            wire::decode(unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? })
                .map_err(Failure::from)?;
        let schema = plugin
            .definition
            .schemas
            .iter()
            .find(|schema| schema.descriptor() == &request.schema)
            .ok_or_else(|| Failure::protocol("undeclared native record schema"))?;
        let identity = request.identity().map_err(Failure::from)?;
        match request.image {
            None => {
                if !request.payload.is_empty() {
                    return Err(Failure::protocol("reference carries record payload"));
                }
                RecordReference::try_new(schema, identity)
                    .map_err(anyhow::Error::from)
                    .map_err(Failure::from)?;
            }
            Some(image) => {
                let image = match image {
                    0 => RecordImage::Full,
                    1 => RecordImage::Patch,
                    2 => RecordImage::Partial,
                    _ => return Err(Failure::protocol("unknown native record image")),
                };
                Record::try_new(
                    schema,
                    identity,
                    image,
                    bytes::Bytes::copy_from_slice(&request.payload),
                )
                .map_err(anyhow::Error::from)
                .map_err(Failure::from)?;
            }
        }
        Ok(())
    })
}

static FACTORY_VTABLE: abi::FactoryVTable = abi::FactoryVTable {
    header: Header::new::<abi::FactoryVTable>(),
    release: Some(release_factory),
    create: Some(create_component),
    assess: Some(update::assess),
    describe: Some(describe_component),
};
unsafe extern "C" fn describe_component(raw: *mut c_void, input: BorrowedBytes) -> Reply {
    transport::reply_boundary(|| {
        let state = unsafe { state_ref::<FactoryState>(raw)? };
        let bytes = unsafe { transport::borrowed_bytes(input, abi::MAX_METADATA_BYTES)? };
        let request: crate::wire::DescribeRequest =
            serde_json::from_slice(bytes).map_err(|error| {
                Failure::protocol(format!("invalid native describe request: {error}"))
            })?;
        let description = state.plugin.definition.factories[state.index]
            .describe(&request)
            .map_err(Failure::from)?;
        description
            .validate(&request.descriptor)
            .map_err(|reason| Failure::protocol(format!("invalid native description: {reason}")))?;
        let bytes = serde_json::to_vec(&description)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)?;
        if bytes.len() > abi::MAX_METADATA_BYTES {
            return Err(Failure::protocol("native description exceeds size limit"));
        }
        Ok(bytes)
    })
}
unsafe extern "C" fn release_factory(state: *mut c_void) {
    transport::drop_boundary(|| unsafe { drop(Box::from_raw(state.cast::<FactoryState>())) });
}

struct Instance {
    execution_scope: crate::telemetry::ExecutionScope,
    component: tokio::sync::Mutex<Component>,
    // Fixed descriptor/capabilities; inspected queries come from the read binding.
    metadata: InstanceMetadata,
    factory: FactoryMetadata,
    factory_state: FactoryState,
    codec: Arc<BinaryEnvelopeCodec>,
    control: ControlSender,
    control_handler: Option<Arc<dyn NativeControlHandler>>,
    wakeup: Option<Arc<dyn WakeupSource>>,
    busy: AtomicBool,
    running: AtomicBool,
    bootstrapping: AtomicBool,
    administration: Arc<StateAdministration>,
    activation_credentials_bound: bool,
    source_schema: Option<Arc<source_schema::SchemaState>>,
    output_reads: Option<Arc<output_reads::ReadBinding>>,
    coordinator: Option<bootstrap_coordination::SourceLease>,
    damaged: Arc<transport::PanicState>,
    admission: bool,
    batching: bool,
    progress: Option<SourceProgressView>,
    recovery: Option<crate::progress::InstanceRecovery>,
    consumer_progress: Option<ConsumerProgressView>,
    consumer_recovery: Option<crate::consumer_progress::InstanceProgress>,
    input_position_policy: Option<crate::input_position::ExportedInputPositionPolicy>,
    consumer: Option<Box<crate::consumer::ConsumerState>>,
}

fn source_recovery(
    component: &Component,
    progress: &SourceProgressView,
) -> anyhow::Result<crate::progress::InstanceRecovery> {
    let Component::Source(source) = component else {
        anyhow::bail!("source progress requires a source");
    };
    anyhow::ensure!(
        source
            .recovery_reader()
            .is_some_and(|reader| reader.same_owner(progress)),
        "native source must use its actual negotiated progress reader"
    );
    let retention = match source.replay_retention() {
        Some((retention, consumer)) => {
            anyhow::ensure!(
                &consumer == progress.component_id(),
                "native replay retention names a different progress owner"
            );
            Some(retention)
        }
        None => None,
    };
    Ok(crate::progress::InstanceRecovery {
        version: abi::recovery::VERSION,
        retention,
    })
}

fn consumer_recovery(
    component: &Component,
    progress: &ConsumerProgressView,
    position_policy: bool,
) -> anyhow::Result<crate::consumer_progress::InstanceProgress> {
    anyhow::ensure!(
        matches!(
            component,
            Component::Source(_) | Component::Transformer(_) | Component::Transactional(_)
        ),
        "consumer progress requires a source or transformer"
    );
    if let Component::Source(source) = component {
        anyhow::ensure!(
            source.recovery_reader().is_none() && source.replay_retention().is_none(),
            "native producer cannot combine consumer and single-owner progress"
        );
    }
    anyhow::ensure!(
        component
            .base()
            .consumer_progress_reader()
            .is_some_and(|reader| reader.same_binding(progress)),
        "native producer must use its actual negotiated consumer progress reader"
    );
    Ok(crate::consumer_progress::InstanceProgress {
        version: abi::consumer_progress::VERSION,
        retention: component.base().consumer_replay_retention(),
        position_policy,
    })
}

fn validate_position_policy(
    component: &Component,
    expected: &Option<crate::input_position::ExportedInputPositionPolicy>,
) -> anyhow::Result<()> {
    let actual = component.base().input_position_policy();
    anyhow::ensure!(
        match (expected, &actual) {
            (None, None) => true,
            (Some(expected), Some(actual)) => expected.is_policy(actual),
            _ => false,
        },
        "native producer changed its captured input position policy"
    );
    Ok(())
}

/// The declared snapshot inputs must be exactly the input ports for which the
/// constructed sink registered a handler. Reading a handler performs no I/O.
fn validate_snapshot_inputs(
    metadata: &FactoryMetadata,
    sink: &mut dyn EnvelopeSink,
) -> anyhow::Result<()> {
    let mut declared = std::collections::BTreeSet::new();
    for port in &metadata.capabilities.snapshot_inputs {
        anyhow::ensure!(
            declared.insert(port),
            "native sink declares snapshot input {port} more than once"
        );
    }
    let mut actual = std::collections::BTreeSet::new();
    for port in &metadata.ports {
        if port.direction() == PortDirection::Input && sink.snapshot_consumer(port.id()).is_some() {
            actual.insert(port.id());
        }
    }
    anyhow::ensure!(
        declared == actual,
        "native sink snapshot handlers do not match its declared snapshot inputs"
    );
    Ok(())
}

/// The single create entry: every bound Host service arrives in one table.
unsafe extern "C" fn create_component(
    state: *mut c_void,
    input: BorrowedBytes,
    bindings: *const abi::services::ServiceBindingsV1,
    out: *mut abi::ComponentHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        let state = unsafe { state_ref::<FactoryState>(state)? };
        let bindings = *unsafe { transport::checked_table(bindings)? };
        if bindings.reserved != 0 || bindings.consumer > 1 {
            return Err(Failure::protocol("invalid native service bindings"));
        }
        let metadata = &state.plugin.definition.metadata.factories[state.index];
        let (request, execution_scope, contextual) = crate::telemetry_transport::decode_creation(
            unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? },
            metadata,
        )
        .map_err(Failure::from)?;
        let create = || -> anyhow::Result<Arc<Instance>> {
            validate_create_request(state, &request)?;
            let resolved = metadata.for_configuration(&request.configuration)?;
            let metadata = &resolved;
            let control = ControlSender::default();
            let factory = &state.plugin.definition.factories[state.index];
            let declared = &metadata.capabilities.services;
            let consumer_bound = bindings.consumer == 1;
            anyhow::ensure!(
                consumer_bound == declared.consumer.is_some(),
                "native consumer requires exactly its declared host-owned delivery service"
            );
            let consumer_mode = declared.consumer;
            let services = ServiceBindings {
                source_progress: (!bindings.source_progress.is_null())
                    .then(|| unsafe {
                        crate::NativeSourceProgress::from_borrowed(bindings.source_progress)
                    })
                    .transpose()?,
                consumer_progress: (!bindings.consumer_progress.is_null())
                    .then(|| unsafe {
                        crate::NativeConsumerProgress::from_borrowed(bindings.consumer_progress)
                    })
                    .transpose()?,
                admission: (!bindings.admission.is_null())
                    .then(|| unsafe {
                        crate::NativeAdmission::from_borrowed(
                            bindings.admission,
                            state.plugin.codec.clone(),
                        )
                        .map(|admission| admission.with_context_transport(contextual))
                    })
                    .transpose()?,
                output_snapshots: (!bindings.output_snapshots.is_null())
                    .then(|| unsafe {
                        crate::NativeOutputSnapshots::from_borrowed(bindings.output_snapshots)
                    })
                    .transpose()?,
                processing: (!bindings.processing.is_null())
                    .then(|| unsafe { crate::NativeProcessing::from_borrowed(bindings.processing) })
                    .transpose()?,
                credentials: (!bindings.credentials.is_null())
                    .then(|| unsafe {
                        crate::identity::CredentialService::from_borrowed(bindings.credentials)
                    })
                    .transpose()?,
                state: (!bindings.state.is_null())
                    .then(|| unsafe { crate::ComponentStateService::from_borrowed(bindings.state) })
                    .transpose()?,
            };
            services.check(declared, metadata.capabilities.indexed_processing)?;
            if let Some(processing) = &services.processing {
                anyhow::ensure!(
                    metadata.capabilities.scheduled_processing == processing.scheduling().is_some(),
                    "native scheduling requires its explicitly declared processing extension"
                );
            }
            let progress = services
                .source_progress
                .as_ref()
                .map(|progress| progress.reader());
            if let Some(reader) = &progress {
                anyhow::ensure!(
                    request
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.graph_id == reader.graph_id())
                        && &request.id != reader.component_id(),
                    "native progress belongs to a different graph or to the source itself"
                );
            }
            let consumer_progress = services
                .consumer_progress
                .as_ref()
                .map(|progress| progress.reader());
            if let Some(reader) = &consumer_progress {
                anyhow::ensure!(
                    request
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scope.graph_id == reader.graph_id())
                        && &request.id == reader.producer_id(),
                    "native consumer progress belongs to a different graph or producer"
                );
            }
            let admission = services.admission.is_some();
            let coordinator = if bindings.coordinator.is_null() {
                None
            } else {
                anyhow::ensure!(
                    declared.bootstrap_coordination,
                    "native factory does not declare source/bootstrap coordination"
                );
                Some(unsafe {
                    bootstrap_coordination::source_lease(bindings.coordinator, state, &request)?
                })
            };
            let created = match &coordinator {
                Some(coordinator) => {
                    // The coordinator constructs its source from the same,
                    // single progress binding (the declaration admits no other
                    // source service beside it).
                    let live = match (&services.source_progress, &services.consumer_progress) {
                        (Some(progress), None) => {
                            crate::SourceBootstrapLiveProgress::Single(progress.reader())
                        }
                        (None, Some(progress)) => {
                            coordinator.validate_consumers(progress.consumer_ids())?;
                            crate::SourceBootstrapLiveProgress::Shared(progress.reader())
                        }
                        _ => anyhow::bail!(
                            "source/bootstrap coordination requires its actual live progress"
                        ),
                    };
                    coordinator.create_source(&request, control.clone(), live)?
                }
                None => factory.create(&request, control.clone(), services)?,
            };
            let mut component = created.component;
            anyhow::ensure!(
                consumer_progress.is_some()
                    || (component.base().consumer_progress_reader().is_none()
                        && component.base().consumer_replay_retention().is_none()
                        && component.base().input_position_policy().is_none()),
                "native consumer progress requires its negotiated service"
            );
            metadata.validate_instance(component.base().descriptor(), &request.id)?;
            let role = match &mut component {
                Component::Source(source) => {
                    anyhow::ensure!(
                        progress.is_some() || source.recovery_reader().is_none(),
                        "native source progress requires its negotiated recovery service"
                    );
                    drasi_computation_contracts::ComponentRole::Source
                }
                Component::Transformer(_) | Component::Transactional(_) => {
                    drasi_computation_contracts::ComponentRole::Transformer
                }
                Component::Sink(sink) => {
                    anyhow::ensure!(
                        metadata.completion == Some(sink.completion()),
                        "native sink completion mismatch"
                    );
                    validate_snapshot_inputs(metadata, sink.as_mut())?;
                    let batching = sink.batching()?;
                    anyhow::ensure!(
                        declared.sink_batching || batching.is_none(),
                        "native sink has undeclared batching"
                    );
                    if let Some(batching) = batching {
                        batching.validate()?;
                    }
                    drasi_computation_contracts::ComponentRole::Sink
                }
                Component::Consumer(_) | Component::TransactionalConsumer(_) => {
                    drasi_computation_contracts::ComponentRole::Sink
                }
                Component::Service(_) => drasi_computation_contracts::ComponentRole::Service,
            };
            anyhow::ensure!(
                metadata.role == role,
                "native factory returned the wrong component role"
            );
            let actual_mode = match &component {
                Component::Consumer(_) => Some(crate::ConsumerMode::External),
                Component::TransactionalConsumer(_) => Some(crate::ConsumerMode::Transactional),
                _ => None,
            };
            anyhow::ensure!(
                actual_mode == consumer_mode,
                "native consumer mode differs from factory declaration"
            );
            anyhow::ensure!(
                metadata.capabilities.transactional
                    == matches!(&component, Component::Transactional(_)),
                "native transactional interface does not match metadata"
            );
            anyhow::ensure!(
                created.control_handler.is_some() == metadata.capabilities.control,
                "native control handler does not match metadata"
            );
            anyhow::ensure!(
                component.base_mut().management().is_some() == metadata.capabilities.management,
                "native management capability mismatch"
            );
            anyhow::ensure!(
                component.base_mut().input_bindings().is_some()
                    == metadata.capabilities.input_binding_updates,
                "native input-binding handler does not match its declared capability"
            );
            if let Ok(transformer) = component.transformer_mut() {
                use drasi_computation_contracts::BootstrapAcceptance;
                let bootstrap = transformer.bootstrap_input().map(|input| match input {
                    crate::BootstrapInput::Quiescent(_) => BootstrapAcceptance::Quiescent,
                    crate::BootstrapInput::Bounded(_) => BootstrapAcceptance::Bounded,
                    crate::BootstrapInput::Durable(_) => BootstrapAcceptance::Durable,
                });
                anyhow::ensure!(
                    bootstrap
                        == metadata
                            .capabilities
                            .bootstrap_input()
                            .map(|(profile, _)| profile),
                    "native bootstrap handler does not match its declared bootstrap input"
                );
                anyhow::ensure!(
                    transformer.durable_output().is_some() == metadata.capabilities.durable_output,
                    "native durable output handler does not match its declared capability"
                );
            }
            let wakeup = component
                .transformer()
                .and_then(|value| value.wakeup_source());
            anyhow::ensure!(
                wakeup.is_some() == metadata.capabilities.wakeups,
                "native wakeup capability mismatch"
            );
            anyhow::ensure!(
                metadata.capabilities.continuations
                    || !component
                        .transformer()
                        .is_some_and(|value| value.has_pending_emissions()),
                "native component has undeclared continuations"
            );
            if let Component::Transactional(step) = &component {
                let input = metadata
                    .ports
                    .iter()
                    .find(|p| p.direction() == PortDirection::Input)
                    .expect("validated");
                let output = metadata
                    .ports
                    .iter()
                    .find(|p| p.direction() == PortDirection::Output)
                    .expect("validated");
                anyhow::ensure!(
                    step.transaction_input_schema().descriptor() == input.schema()
                        && step.transaction_output_schema().descriptor() == output.schema(),
                    "native transactional schemas differ from factory ports"
                );
            }
            let configuration = component.base().configuration()?;
            metadata.configuration.validate(&configuration)?;
            let recovery = progress
                .as_ref()
                .map(|progress| source_recovery(&component, progress))
                .transpose()?;
            let damaged = Arc::new(transport::PanicState::default());
            let input_position_policy = component
                .base()
                .input_position_policy()
                .map(|policy| {
                    crate::input_position::ExportedInputPositionPolicy::new(policy, damaged.clone())
                })
                .transpose()?;
            validate_position_policy(&component, &input_position_policy)?;
            let consumer_recovery = consumer_progress
                .as_ref()
                .map(|progress| {
                    consumer_recovery(&component, progress, input_position_policy.is_some())
                })
                .transpose()?;
            let consumer = consumer_mode
                .map(|mode| {
                    crate::consumer::ConsumerState::new(
                        mode,
                        &request,
                        &state.plugin.definition.schemas,
                    )
                    .map(Box::new)
                })
                .transpose()?;
            let output_reads = output_reads::capture(
                metadata,
                component.base().descriptor(),
                component.base().output_readers(),
                state.plugin.codec.clone(),
                damaged.clone(),
                state.plugin.io.clone(),
            )?;
            let source_schema = match &component {
                Component::Source(source) => source
                    .source_schema_reader()
                    .map(source_schema::SchemaState::new),
                _ => None,
            };
            Ok(Arc::new(Instance {
                execution_scope: execution_scope
                    .with_context(crate::telemetry::ExecutionContext::default()),
                metadata: InstanceMetadata {
                    descriptor: metadata.descriptor(request.id.clone())?,
                    capabilities: metadata.capabilities.clone(),
                    state_reads: output_reads
                        .as_ref()
                        .map(|reads| reads.state_reads(metadata))
                        .unwrap_or_default(),
                    queries: Default::default(),
                },
                component: tokio::sync::Mutex::new(component),
                factory: metadata.clone(),
                factory_state: FactoryState {
                    plugin: state.plugin.clone(),
                    index: state.index,
                },
                codec: state.plugin.codec.clone(),
                control,
                control_handler: created.control_handler,
                wakeup,
                busy: AtomicBool::new(false),
                running: AtomicBool::new(false),
                bootstrapping: AtomicBool::new(false),
                administration: Arc::new(StateAdministration::new(request.clone(), configuration)),
                activation_credentials_bound: request.activation_credentials_bound,
                source_schema,
                output_reads,
                coordinator,
                damaged,
                admission,
                batching: declared.sink_batching,
                progress,
                recovery,
                consumer_progress,
                consumer_recovery,
                input_position_policy,
                consumer,
            }))
        };
        let instance = execution_scope.in_scope(create).map_err(Failure::from)?;
        unsafe {
            transport::write_out(
                out,
                abi::ComponentHandle {
                    state: Box::into_raw(Box::new(instance)).cast(),
                    vtable: &COMPONENT_VTABLE,
                },
            )
        }
    })
}

static COMPONENT_VTABLE: abi::ComponentVTable = abi::ComponentVTable {
    header: Header::new::<abi::ComponentVTable>(),
    release: Some(release_component),
    inspect: Some(inspect_component),
    configuration: Some(configuration),
    bind_control: Some(bind_control),
    begin: Some(begin),
};
unsafe extern "C" fn release_component(state: *mut c_void) {
    transport::drop_boundary(|| {
        let instance = unsafe { Box::from_raw(state.cast::<Arc<Instance>>()) };
        // Release fences borrowed capabilities but cannot run or acknowledge
        // asynchronous disposal. The owner must have awaited DISPOSE first.
        if instance.administration.fence_independent(true).is_err() {
            instance.damaged.quarantine();
        }
        if let Some(schema) = &instance.source_schema {
            schema.deactivate();
        }
        if let Some(reads) = &instance.output_reads {
            reads.retire();
        }
        drop(instance);
    });
}
unsafe extern "C" fn inspect_component(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        let mut metadata = instance.metadata.clone();
        if let Some(reads) = &instance.output_reads {
            metadata.queries = reads.query_descriptions()?;
        }
        serde_json::to_vec(&metadata)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)
    })
}
unsafe extern "C" fn inspect_recovery(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        let recovery = instance.recovery.as_ref().ok_or_else(|| {
            Failure::new(abi::status::UNSUPPORTED, "source progress is not bound")
        })?;
        crate::progress::encode(recovery).map_err(Failure::from)
    })
}
unsafe extern "C" fn inspect_consumer_progress(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        let progress = instance.consumer_recovery.as_ref().ok_or_else(|| {
            Failure::new(abi::status::UNSUPPORTED, "consumer progress is not bound")
        })?;
        crate::consumer_progress::encode(progress).map_err(Failure::from)
    })
}
unsafe extern "C" fn input_position_policy(
    state: *mut c_void,
    out: *mut abi::consumer_progress::InputPositionPolicyV1,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if instance.consumer_progress.is_none() {
            return Err(Failure::new(
                abi::status::UNSUPPORTED,
                "consumer progress is not bound",
            ));
        }
        let policy = instance.input_position_policy.as_ref().map_or_else(
            abi::consumer_progress::InputPositionPolicyV1::null,
            crate::input_position::ExportedInputPositionPolicy::table,
        );
        unsafe { transport::write_out(out, policy) }
    })
}
unsafe extern "C" fn configuration(state: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if instance.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        let component = instance.component.try_lock().map_err(|_| {
            Failure::new(
                abi::status::BUSY,
                "configuration requires a data-operation boundary",
            )
        })?;
        let configuration = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            instance
                .execution_scope
                .in_scope(|| component.base().configuration().map_err(Failure::from))
        })) {
            Ok(result) => {
                if result
                    .as_ref()
                    .is_err_and(|failure| failure.code == abi::status::PANICKED)
                {
                    instance.damaged.quarantine();
                }
                result?
            }
            Err(_) => {
                instance.damaged.quarantine();
                return Err(Failure::panicked());
            }
        };
        instance
            .factory
            .configuration
            .validate(&configuration)
            .map_err(Failure::from)?;
        serde_json::to_vec(&configuration)
            .map_err(anyhow::Error::from)
            .map_err(Failure::from)
    })
}
unsafe extern "C" fn bind_control(state: *mut c_void, control: *const abi::Control) -> Status {
    transport::status_boundary(|| {
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? };
        if !instance.factory.capabilities.control {
            return Err(Failure::new(
                abi::status::UNSUPPORTED,
                "native component has no control interface",
            ));
        }
        if instance.administration.state()?.retiring {
            return Err(Failure::closed());
        }
        unsafe { instance.control.bind(control) }
    })
}

struct BusyGuard(Arc<Instance>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.damaged.quarantine();
        }
        self.0.busy.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn begin(
    state: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    unsafe { begin_operation(state, code, input, transaction, out, None) }
}

static PLUGIN_TELEMETRY_V3: abi::telemetry::PluginTelemetryV3 = abi::telemetry::PluginTelemetryV3 {
    header: Header::new::<abi::telemetry::PluginTelemetryV3>(),
    version: abi::telemetry::VERSION_V3,
    capabilities: abi::telemetry::CONTEXT | abi::telemetry::HANDLED_TIMING,
    reserved: 0,
    begin: Some(begin_timing),
};

static PLUGIN_TELEMETRY_V4: abi::telemetry::PluginTelemetryV4 = abi::telemetry::PluginTelemetryV4 {
    header: Header::new::<abi::telemetry::PluginTelemetryV4>(),
    version: abi::telemetry::VERSION_V4,
    capabilities: abi::telemetry::CONTEXT | abi::telemetry::QUERY_OBSERVATIONS,
    reserved: 0,
    supports_factory: Some(supports_query_factory),
    with_scope: Some(crate::telemetry_bridge::with_query_scope),
};

unsafe extern "C" fn supports_query_factory(state: *mut c_void, out: *mut u32) -> Status {
    transport::status_boundary(|| {
        let state = unsafe { state_ref::<FactoryState>(state)? };
        let factory = state
            .plugin
            .definition
            .factories
            .get(state.index)
            .ok_or_else(|| Failure::protocol("invalid native query factory index"))?;
        let supported = factory.supports_query_instrumentation();
        let metadata = &state.plugin.definition.metadata.factories[state.index];
        if supported
            && (metadata.role != ComponentRole::Transformer
                || metadata.semantic_kind() != ComponentSemanticKind::Query)
        {
            return Err(Failure::protocol(
                "query instrumentation requires a semantic query transformer",
            ));
        }
        unsafe { transport::write_out(out, u32::from(supported)) }
    })
}

unsafe extern "C" fn begin_timing(
    state: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    host: *const abi::telemetry::HostTimingV3,
    out: *mut abi::OperationHandle,
) -> Status {
    transport::status_boundary(|| {
        let client =
            unsafe { crate::timing_transport::Client::new(host) }.map_err(Failure::from)?;
        let request = crate::timing_transport::decode_request(
            unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? },
            client.as_ref(),
        )
        .map_err(Failure::from)?;
        crate::telemetry::ExecutionScope::capture()
            .with_timing_transport(Some(client))
            .in_scope(|| unsafe {
                transport::take_status(begin_operation(
                    state,
                    code,
                    BorrowedBytes::new(&request.payload),
                    transaction,
                    out,
                    Some(request.contexts),
                ))
            })
    })
}

unsafe extern "C" fn begin_context(
    state: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    transport::status_boundary(|| {
        let request = crate::telemetry_transport::decode_request(unsafe {
            transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)?
        })
        .map_err(|error| Failure::protocol(error.to_string()))?;
        unsafe {
            transport::take_status(begin_operation(
                state,
                code,
                BorrowedBytes::new(&request.payload),
                transaction,
                out,
                Some(request.contexts),
            ))
        }
    })
}

unsafe fn begin_operation(
    state: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
    contexts: Option<crate::telemetry_transport::OperationContexts>,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? }.clone();
        let input = unsafe { copy_input(input)? };
        if (code == abi::operation::TRANSACT) == transaction.is_null() {
            return Err(Failure::protocol(
                "transaction capability is required only for TRANSACT",
            ));
        }
        if code == abi::operation::APPLY {
            return Err(Failure::protocol(
                "native APPLY is issued only through the management table",
            ));
        }
        let transaction = if transaction.is_null() {
            None
        } else {
            Some(unsafe { RetainedTransaction::new(transaction)? })
        };
        let operation = start_contextual_operation(instance, code, input, transaction, contexts)?;
        unsafe { transport::write_out(out, operation) }
    })
}

/// Lifecycle operations whose payload is a [`wire::LifecycleRequest`].
fn is_lifecycle(code: u32) -> bool {
    use abi::operation::*;
    matches!(
        code,
        INITIALIZE | START | PAUSE | RESUME | STOP | DISPOSE | APPLY
    )
}

/// Shared by component `begin` and management `apply`: one busy slot, one
/// state machine, one fencing and quiescence path.
fn start_operation(
    instance: Arc<Instance>,
    code: u32,
    input: Vec<u8>,
    transaction: Option<RetainedTransaction>,
) -> Result<abi::OperationHandle, Failure> {
    start_contextual_operation(instance, code, input, transaction, None)
}

/// [`start_operation`] carrying the execution contexts negotiated through the
/// telemetry table, if any.
fn start_contextual_operation(
    instance: Arc<Instance>,
    code: u32,
    input: Vec<u8>,
    transaction: Option<RetainedTransaction>,
    contexts: Option<crate::telemetry_transport::OperationContexts>,
) -> Result<abi::OperationHandle, Failure> {
    let c = &instance.factory.capabilities;
    use abi::operation::*;
    if !matches!(
        code,
        TRANSFORM | HANDLE | SNAPSHOT | HANDLE_BATCH | DELIVERY_COMPLETED
    ) {
        if let Some(contexts) = &contexts {
            contexts.require_empty_inputs().map_err(Failure::from)?;
        }
    }
    let scope = match contexts.as_ref() {
        Some(contexts) => instance
            .execution_scope
            .with_context(contexts.operation.clone())
            .with_timing_transport(crate::telemetry::ExecutionScope::current_timing_transport()),
        None => instance.execution_scope.with_context(Default::default()),
    };
    let cleanup = matches!(code, STOP | DISPOSE);
    if !cleanup && instance.damaged.is_damaged() {
        return Err(Failure::panicked());
    }
    let allowed = match code {
        INITIALIZE | START | STOP | DISPOSE | PAUSE | RESUME | WORKER_FAILURE => true,
        NEXT => {
            instance.factory.role == drasi_computation_contracts::ComponentRole::Source
                && !instance.admission
        }
        TRANSFORM | DELIVERY_COMPLETED => {
            instance.factory.role == drasi_computation_contracts::ComponentRole::Transformer
        }
        HANDLE => instance.factory.role == drasi_computation_contracts::ComponentRole::Sink,
        HANDLE_BATCH => instance.batching,
        RUN => instance.factory.role == drasi_computation_contracts::ComponentRole::Service,
        CONTINUE => c.continuations,
        WAKE_WAIT | WAKE_PENDING | ON_WAKEUP => c.wakeups,
        SNAPSHOT => !c.snapshot_inputs.is_empty(),
        CONTROL => c.control,
        TRANSACT => c.transactional,
        APPLY => c.management,
        BIND_INPUTS => c.input_binding_updates,
        BOOTSTRAP_INPUT | BOOTSTRAP_COMPLETE => c.provider_bootstrap().is_some(),
        BOOTSTRAP_STATUS => c.durable_bootstrap.is_some() || c.bootstrap_optional,
        BOOTSTRAP_RESET | BOOTSTRAP_REBUILD => c.durable_bootstrap.is_some(),
        DELIVERY_RESUME => c.durable_output,
        _ => false,
    };
    if !allowed {
        return Err(Failure::new(
            abi::status::UNSUPPORTED,
            "unsupported native component operation",
        ));
    }
    let context = if is_lifecycle(code) {
        let mut context: wire::LifecycleRequest = wire::decode(&input)
            .map_err(|_| Failure::protocol("invalid native lifecycle context"))?;
        if let Some(update) = context.update.as_mut() {
            update::validate_apply(&instance, update).map_err(Failure::from)?;
        }
        Some(context)
    } else {
        None
    };
    let guard = if matches!(code, CONTROL | WAKE_WAIT | WAKE_PENDING | WORKER_FAILURE) {
        None
    } else {
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(
                    abi::status::BUSY,
                    "native data/lifecycle operation is already active",
                )
            })?;
        Some(BusyGuard(instance.clone()))
    };
    let runtime = instance.factory_state.plugin.io.runtime()?;
    let acknowledged = instance
        .administration
        .prepare(&instance, code, context.as_ref())?;
    let independent = if matches!(code, CONTROL | WAKE_WAIT | WAKE_PENDING | WORKER_FAILURE) {
        Some(
            instance
                .administration
                .claim_independent(instance.damaged.clone())?,
        )
    } else {
        None
    };
    if !acknowledged && matches!(code, INITIALIZE | START | STOP | PAUSE | APPLY | DISPOSE) {
        let permanent = code == DISPOSE;
        if code != START {
            instance.administration.fence_independent(permanent)?;
        }
        if let Some(schema) = &instance.source_schema {
            schema.deactivate();
        }
        // A paused component keeps its committed output, so its snapshot and
        // follow leases stay open across the pause; the graph keeps its read
        // epoch too.
        if let Some(reads) = instance.output_reads.as_ref().filter(|_| code != PAUSE) {
            if permanent {
                reads.retire();
            } else {
                reads.deactivate()?;
            }
        }
    }
    let damaged = instance.damaged.clone();
    let token = crate::lifecycle::CancellationToken::new();
    let call = Call {
        code,
        input,
        context,
        token: token.clone(),
        contexts,
    };
    let timing = crate::telemetry::ExecutionScope::current_timing_transport();
    // Select before boxing so ordinary operations retain no consumer future.
    // A worker-failure wait is cancelled at every processing boundary; it
    // touches no delivery, so it must not mark the consumer interrupted.
    let operation = if instance.consumer.is_some() && code != WORKER_FAILURE {
        transport::export_cancellable_operation(
            scope.scope(async move {
                let _guard = guard;
                let consumer = instance.consumer.as_ref().expect("checked consumer");
                consumer
                    .run(execute_guarded(
                        instance.clone(),
                        call,
                        transaction,
                        acknowledged,
                        independent,
                    ))
                    .await
            }),
            Some(runtime),
            damaged,
            cleanup,
            token,
            timing,
        )
    } else {
        transport::export_cancellable_operation(
            scope.scope(async move {
                let _guard = guard;
                execute_guarded(instance, call, transaction, acknowledged, independent).await
            }),
            Some(runtime),
            damaged,
            cleanup,
            token,
            timing,
        )
    };
    Ok(operation)
}

/// One accepted component operation.
struct Call {
    code: u32,
    input: Vec<u8>,
    context: Option<wire::LifecycleRequest>,
    token: crate::lifecycle::CancellationToken,
    /// Execution contexts negotiated through the telemetry table, if any.
    contexts: Option<crate::telemetry_transport::OperationContexts>,
}

impl Call {
    fn scope(&self) -> crate::lifecycle::OperationScope {
        self.context
            .as_ref()
            .expect("lifecycle operation has a context")
            .scope(self.token.clone())
    }
}

/// Waits until independent calls, schema reads and output reads drain.
async fn quiesce(instance: &Instance) -> anyhow::Result<()> {
    instance.administration.wait_for_independent_calls().await?;
    if let Some(schema) = &instance.source_schema {
        schema.wait_quiescent().await?;
    }
    if let Some(reads) = &instance.output_reads {
        reads.wait_quiescent().await?;
    }
    Ok(())
}

/// Cancels the hook token when the host's deadline passes; hooks finish
/// cooperatively and the host still owns the hard timeout.
fn deadline_watch(scope: &crate::lifecycle::OperationScope) -> Option<tokio::task::JoinHandle<()>> {
    let deadline = scope.deadline()?;
    let token = scope.cancellation().clone();
    Some(tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        token.cancel();
    }))
}

/// Runs a lifecycle hook with its deadline watcher.
async fn run_hook<T>(
    scope: &crate::lifecycle::OperationScope,
    hook: impl std::future::Future<Output = crate::lifecycle::LifecycleResult<T>>,
) -> anyhow::Result<T> {
    let watch = deadline_watch(scope);
    let result = hook.await;
    if let Some(watch) = watch {
        watch.abort();
    }
    result.map_err(anyhow::Error::from)
}

async fn execute_guarded(
    instance: Arc<Instance>,
    call: Call,
    transaction: Option<RetainedTransaction>,
    acknowledged: bool,
    independent: Option<IndependentGuard>,
) -> Result<Vec<u8>, Failure> {
    let work = async {
        execute(instance, call, transaction, acknowledged)
            .await
            .map_err(Failure::from)
    };
    match independent {
        Some(guard) => guard.run(work).await,
        None => work.await,
    }
}

async fn execute(
    instance: Arc<Instance>,
    call: Call,
    transaction: Option<RetainedTransaction>,
    acknowledged: bool,
) -> anyhow::Result<Vec<u8>> {
    let contextual = call.contexts.is_some();
    let mut output_contexts = Vec::new();
    let payload = execute_payload(
        instance,
        call,
        transaction,
        &mut output_contexts,
        acknowledged,
    )
    .await?;
    crate::telemetry_transport::encode_reply(payload, &output_contexts, contextual)
}

async fn execute_payload(
    instance: Arc<Instance>,
    call: Call,
    transaction: Option<RetainedTransaction>,
    output_contexts: &mut Vec<crate::telemetry::ExecutionContext>,
    acknowledged: bool,
) -> anyhow::Result<Vec<u8>> {
    use abi::operation::*;
    let code = call.code;
    if acknowledged {
        if code == STOP {
            if let Some(consumer) = &instance.consumer {
                consumer.clear()?;
            }
        }
        return Ok(Vec::new());
    }
    if code == APPLY {
        return management::execute_apply(instance, call).await;
    }
    if code == WORKER_FAILURE {
        // Observation only: independent of bootstrap coordination and data.
        let reason = instance.damaged.wait_worker_failure().await;
        return Err(Failure::failed(reason).retryable().into());
    }
    let input = &call.input;
    let contexts = &call.contexts;
    if !matches!(code, STOP | DISPOSE) {
        if let Some(coordinator) = &instance.coordinator {
            coordinator.check_active()?;
        }
    }
    if code == CONTROL {
        instance
            .control_handler
            .as_ref()
            .expect("validated")
            .on_message(wire::decode(input)?, instance.control.clone())
            .await?;
        return Ok(Vec::new());
    }
    if code == WAKE_WAIT {
        instance.wakeup.as_ref().expect("validated").wait().await?;
        return Ok(Vec::new());
    }
    if code == WAKE_PENDING {
        return wire::encode(
            &instance
                .wakeup
                .as_ref()
                .expect("validated")
                .has_pending()
                .await?,
        );
    }
    if matches!(code, INITIALIZE | STOP | PAUSE | DISPOSE) {
        quiesce(&instance).await?;
    }
    let mut component = instance.component.lock().await;
    if !matches!(
        code,
        INITIALIZE
            | START
            | STOP
            | DISPOSE
            | PAUSE
            | RESUME
            | BIND_INPUTS
            | BOOTSTRAP_INPUT
            | BOOTSTRAP_COMPLETE
            | BOOTSTRAP_STATUS
            | BOOTSTRAP_RESET
            | BOOTSTRAP_REBUILD
            | TRANSACT
    ) {
        anyhow::ensure!(
            instance.running.load(Ordering::Acquire),
            "native component has not started"
        );
    }
    match code {
        INITIALIZE => {
            let scope = call.scope();
            let context = crate::lifecycle::InitializeContext::new(scope.clone());
            run_hook(&scope, component.base_mut().initialize(&context)).await?;
            instance.administration.state()?.initialization = Initialization::Complete;
            instance.administration.activate_independent()?;
        }
        START => {
            if let Some(consumer) = &instance.consumer {
                consumer.check_ready()?;
            }
            instance.administration.activate_independent()?;
            if let Some(progress) = &instance.progress {
                anyhow::ensure!(
                    Some(source_recovery(&component, progress)?) == instance.recovery,
                    "native source changed its negotiated recovery contract"
                );
            }
            if let Some(progress) = &instance.consumer_progress {
                anyhow::ensure!(
                    Some(consumer_recovery(
                        &component,
                        progress,
                        instance.input_position_policy.is_some()
                    )?) == instance.consumer_recovery,
                    "native producer changed its negotiated consumer progress contract"
                );
                validate_position_policy(&component, &instance.input_position_policy)?;
            }
            if let Some(coordinator) = &instance.coordinator {
                coordinator.starting()?;
            }
            let scope = call.scope();
            let credentials = call
                .context
                .as_ref()
                .and_then(|context| context.credentials.clone());
            let fresh_start = call
                .context
                .as_ref()
                .and_then(|context| context.fresh_start);
            let mut context = crate::lifecycle::StartContext::new(scope.clone(), credentials)
                .with_fresh_start(fresh_start)
                .with_unconnected_inputs(
                    call.context.as_ref().is_some_and(|c| c.unconnected_inputs),
                )
                .with_state_subscribers(call.context.as_ref().is_some_and(|c| c.state_subscribers));
            // Workers of an earlier activation were joined by its STOP.
            instance.damaged.clear_worker_failure();
            let started = run_hook(&scope, component.base_mut().start(&mut context)).await;
            drop(context);
            if instance.activation_credentials_bound {
                started.map_err(|error| {
                    // Only a credential-free reason survives redaction.
                    let unsupported = error
                        .chain()
                        .find_map(|cause| {
                            cause.downcast_ref::<crate::identity::UnsupportedCredentials>()
                        })
                        .copied();
                    let redacted = match unsupported {
                        Some(unsupported) => anyhow::anyhow!(
                            "native activation with credentials failed: {unsupported}"
                        ),
                        None => anyhow::anyhow!("native activation with credentials failed"),
                    };
                    match error.downcast::<crate::lifecycle::LifecycleError>() {
                        Ok(error) => anyhow::Error::from(crate::lifecycle::LifecycleError::new(
                            error.kind(),
                            redacted,
                        )),
                        Err(_) => redacted,
                    }
                })?;
            } else {
                started?;
            }
            let bootstrapping = instance.factory.capabilities.provider_bootstrap().is_some();
            if let Some(progress) = &instance.progress {
                anyhow::ensure!(
                    Some(source_recovery(&component, progress)?) == instance.recovery,
                    "native source changed its recovery contract during activation"
                );
            }
            if let Some(progress) = &instance.consumer_progress {
                anyhow::ensure!(
                    Some(consumer_recovery(
                        &component,
                        progress,
                        instance.input_position_policy.is_some()
                    )?) == instance.consumer_recovery,
                    "native producer changed its consumer progress contract during activation"
                );
                validate_position_policy(&component, &instance.input_position_policy)?;
            }
            if let Some(schema) = &instance.source_schema {
                schema.activate()?;
            }
            if let Some(reads) = instance.output_reads.as_ref().filter(|_| !bootstrapping) {
                reads.activate()?;
            }
            {
                let mut state = instance.administration.state()?;
                state.activation = Activation::Started;
                state.processing = Processing::Running;
            }
            instance
                .bootstrapping
                .store(bootstrapping, Ordering::Release);
            instance.running.store(!bootstrapping, Ordering::Release);
        }
        STOP => {
            instance.running.store(false, Ordering::Release);
            instance.bootstrapping.store(false, Ordering::Release);
            if let Some(coordinator) = &instance.coordinator {
                coordinator.stopping();
            }
            let stop_hook_complete = instance.administration.state()?.stop_hook_complete;
            if !stop_hook_complete {
                let scope = call.scope();
                let mode = call
                    .context
                    .as_ref()
                    .and_then(|context| context.stop_mode)
                    .expect("validated stop mode");
                let context = crate::lifecycle::StopContext::new(scope.clone(), mode);
                run_hook(&scope, component.base_mut().stop(&context)).await?;
                instance.administration.state()?.stop_hook_complete = true;
            }
            if let Some(consumer) = &instance.consumer {
                consumer.clear()?;
            }
            if let Some(coordinator) = &instance.coordinator {
                coordinator.stopped();
            }
            if let Some(reads) = &instance.output_reads {
                reads.retain_recovery()?;
            }
            let mut state = instance.administration.state()?;
            state.activation = Activation::Stopped;
            state.processing = Processing::Running;
        }
        DISPOSE => {
            if let Some(consumer) = &instance.consumer {
                consumer.clear()?;
            }
            let scope = call.scope();
            let request = call
                .context
                .as_ref()
                .and_then(|context| context.dispose)
                .expect("validated dispose request");
            let credentials = call
                .context
                .as_ref()
                .and_then(|context| context.credentials.clone());
            let context = crate::lifecycle::DisposeContext::new(
                scope.clone(),
                request.reason,
                request.intent,
                request.attempt,
            )?
            .with_credentials(credentials);
            run_hook(&scope, component.base_mut().dispose(&context)).await?;
            instance.administration.state()?.disposed = true;
        }
        PAUSE => {
            let scope = call.scope();
            let context = crate::lifecycle::PauseContext::new(scope.clone());
            run_hook(&scope, component.base_mut().pause(&context)).await?;
            instance.administration.state()?.processing = Processing::Paused;
            instance.administration.activate_independent()?;
        }
        RESUME => {
            let scope = call.scope();
            let context = crate::lifecycle::ResumeContext::new(scope.clone());
            run_hook(&scope, component.base_mut().resume(&context)).await?;
            if let Some(schema) = &instance.source_schema {
                schema.activate()?;
            }
            if let Some(reads) = &instance.output_reads {
                reads.resume()?;
            }
            instance.administration.activate_independent()?;
            instance.administration.state()?.processing = Processing::Running;
        }
        BIND_INPUTS => {
            let bindings: Vec<drasi_computation_contracts::InputBinding> = wire::decode(input)?;
            for binding in &bindings {
                anyhow::ensure!(
                    instance.metadata.descriptor.ports().iter().any(|port| {
                        port.direction() == PortDirection::Input && port.id() == &binding.input_port
                    }),
                    "native input-binding update names an undeclared input port"
                );
            }
            component
                .base_mut()
                .input_bindings()
                .ok_or_else(|| anyhow::anyhow!("component does not declare input-binding updates"))?
                .bind_inputs(&bindings)
                .await?;
        }
        BOOTSTRAP_INPUT => {
            anyhow::ensure!(
                instance.bootstrapping.load(Ordering::Acquire),
                "native transformer is not initializing"
            );
            let input = wire::decode::<wire::Envelope>(input)?.into_input(&instance.codec)?;
            anyhow::ensure!(
                instance.factory.capabilities.provider_bootstrap() == Some(&input.port),
                "bootstrap envelope targets an undeclared initialization input"
            );
            wire::check_port(
                &instance.metadata.descriptor,
                &input.port,
                &input.envelope,
                PortDirection::Input,
            )?;
            bootstrap_input(&mut component)?.bootstrap(input).await?;
        }
        BOOTSTRAP_COMPLETE => {
            anyhow::ensure!(
                instance.bootstrapping.load(Ordering::Acquire),
                "native transformer is not awaiting bootstrap completion"
            );
            let completion = if instance.factory.capabilities.quiescent_bootstrap.is_none() {
                drasi_computation_contracts::BootstrapCompletion::try_from(wire::decode::<
                    crate::bootstrap::Completed,
                >(
                    input
                )?)?
            } else {
                anyhow::ensure!(
                    input.is_empty(),
                    "quiescent bootstrap has no completion payload"
                );
                drasi_computation_contracts::BootstrapCompletion::default()
            };
            bootstrap_input(&mut component)?
                .bootstrap_completed(completion)
                .await?;
            instance.bootstrapping.store(false, Ordering::Release);
            instance.running.store(true, Ordering::Release);
            if let Some(reads) = &instance.output_reads {
                reads.activate()?;
            }
        }
        BOOTSTRAP_STATUS => {
            anyhow::ensure!(
                input.is_empty() && !instance.running.load(Ordering::Acquire),
                "native transformer cannot inspect bootstrap requirements while running"
            );
            return wire::encode(&bootstrap_input(&mut component)?.bootstrap_status()?);
        }
        BOOTSTRAP_REBUILD => {
            anyhow::ensure!(
                instance.bootstrapping.load(Ordering::Acquire),
                "native transformer is not initializing"
            );
            let crate::BootstrapInput::Durable(handler) = bootstrap_input(&mut component)? else {
                anyhow::bail!("a rebuild requires a durable bootstrap input");
            };
            return wire::encode(&handler.begin_rebuild(wire::decode(input)?)?);
        }
        BOOTSTRAP_RESET => {
            anyhow::ensure!(
                input.is_empty() && instance.bootstrapping.load(Ordering::Acquire),
                "native transformer is not initializing"
            );
            match bootstrap_input(&mut component)? {
                crate::BootstrapInput::Durable(input) => input.reset_bootstrap().await?,
                crate::BootstrapInput::Quiescent(_) | crate::BootstrapInput::Bounded(_) => {
                    anyhow::bail!("a volatile bootstrap input cannot be reset in-place")
                }
            }
        }
        DELIVERY_RESUME => {
            anyhow::ensure!(input.is_empty(), "delivery resumption takes no payload");
            durable_output(&mut component)?.resume_delivery()?;
        }
        NEXT => {
            let Component::Source(source) = &mut *component else {
                unreachable!("validated role")
            };
            let output = source.next().await?;
            if let Some(coordinator) = &instance.coordinator {
                coordinator.check_active()?;
            }
            if let Some(output) = &output {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &output.port,
                    &output.envelope,
                    PortDirection::Output,
                )?;
            }
            if contexts.is_some()
                || output
                    .as_ref()
                    .is_some_and(|output| !output.execution_context.is_empty())
            {
                *output_contexts = output
                    .iter()
                    .map(|output| output.execution_context.clone())
                    .collect();
            }
            return wire::encode(
                &output
                    .as_ref()
                    .map(|output| wire::Envelope::output(output, &instance.codec))
                    .transpose()?,
            );
        }
        TRANSFORM | CONTINUE | ON_WAKEUP => {
            let transformer = component.transformer_mut()?;
            let outputs = match code {
                TRANSFORM => {
                    let mut input =
                        wire::decode::<wire::Envelope>(input)?.into_input(&instance.codec)?;
                    input.execution_context =
                        crate::telemetry_transport::input_context(contexts.as_ref(), 0, 1)?;
                    wire::check_port(
                        &instance.metadata.descriptor,
                        &input.port,
                        &input.envelope,
                        PortDirection::Input,
                    )?;
                    transformer.transform(input).await?
                }
                CONTINUE => transformer.continue_transform().await?,
                _ => transformer.on_wakeup().await?,
            };
            let pending = transformer.has_pending_emissions();
            anyhow::ensure!(
                !pending || instance.factory.capabilities.continuations,
                "native transformer produced undeclared continuation work"
            );
            for output in &outputs {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &output.port,
                    &output.envelope,
                    PortDirection::Output,
                )?;
            }
            if contexts.is_some()
                || outputs
                    .iter()
                    .any(|output| !output.execution_context.is_empty())
            {
                *output_contexts = outputs
                    .iter()
                    .map(|output| output.execution_context.clone())
                    .collect();
            }
            let query_observation = if instance.factory.capabilities.query_observations {
                let port = &instance.factory.capabilities.output_queries[0];
                if outputs.iter().any(|output| &output.port == port) {
                    let reader = instance
                        .output_reads
                        .as_ref()
                        .context("missing query observation binding")?
                        .readers
                        .ports()
                        .get(port)
                        .and_then(|output| output.query())
                        .context("missing query observation reader")?;
                    let observation = reader.query_observation().await?;
                    observation.validate(
                        instance.metadata.descriptor.id(),
                        &instance
                            .output_reads
                            .as_ref()
                            .context("missing query observation binding")?
                            .query_description(port)?,
                    )?;
                    Some(crate::output_reads::WireQueryObservation::new(
                        &observation,
                    )?)
                } else {
                    None
                }
            } else {
                None
            };
            return wire::encode(&wire::OutputBatch {
                outputs: outputs
                    .iter()
                    .map(|output| wire::Envelope::output(output, &instance.codec))
                    .collect::<anyhow::Result<_>>()?,
                pending,
                query_observation,
            });
        }
        DELIVERY_COMPLETED => {
            let outputs: Vec<wire::Envelope> = wire::decode(input)?;
            if let Some(contexts) = contexts {
                contexts.require_inputs(outputs.len())?;
            }
            let total = outputs.len();
            let outputs = outputs
                .into_iter()
                .enumerate()
                .map(|(index, output)| {
                    Ok(output.into_output(&instance.codec)?.with_execution_context(
                        crate::telemetry_transport::input_context(contexts.as_ref(), index, total)?,
                    ))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            for output in &outputs {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &output.port,
                    &output.envelope,
                    PortDirection::Output,
                )?;
            }
            if instance.factory.capabilities.durable_output {
                durable_output(&mut component)?
                    .delivery_completed(&outputs)
                    .await?;
            } else {
                component
                    .transformer_mut()?
                    .delivery_completed(&outputs)
                    .await?;
            }
        }
        HANDLE_BATCH => {
            let Component::Sink(sink) = &mut *component else {
                anyhow::bail!("batching requires an ordinary native sink");
            };
            let batch: Vec<wire::Envelope> = wire::decode(input)?;
            anyhow::ensure!(
                batch.len() <= 1024,
                "native sink batch input limit exceeded"
            );
            if let Some(contexts) = contexts {
                contexts.require_inputs(batch.len())?;
            }
            let total = batch.len();
            let inputs = batch
                .into_iter()
                .enumerate()
                .map(|(index, input)| {
                    Ok(input.into_input(&instance.codec)?.with_execution_context(
                        crate::telemetry_transport::input_context(contexts.as_ref(), index, total)?,
                    ))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            let policy = sink
                .batching()?
                .ok_or_else(|| anyhow::anyhow!("sink batching is disabled"))?;
            policy.validate_inputs(&inputs)?;
            for input in &inputs {
                wire::check_port(
                    &instance.metadata.descriptor,
                    &input.port,
                    &input.envelope,
                    PortDirection::Input,
                )?;
            }
            sink.handle_batch(inputs).await?;
        }
        HANDLE | SNAPSHOT => {
            let Component::Sink(sink) = &mut *component else {
                anyhow::bail!(
                    "native consumer operations require their negotiated delivery service"
                );
            };
            let input = wire::decode::<wire::Envelope>(input)?
                .into_input(&instance.codec)?
                .with_execution_context(crate::telemetry_transport::input_context(
                    contexts.as_ref(),
                    0,
                    1,
                )?);
            wire::check_port(
                &instance.metadata.descriptor,
                &input.port,
                &input.envelope,
                PortDirection::Input,
            )?;
            if code == SNAPSHOT {
                let port = input.port.clone();
                anyhow::ensure!(
                    instance
                        .factory
                        .capabilities
                        .snapshot_inputs
                        .contains(&port),
                    "native sink input {port} has no registered snapshot capability"
                );
                let Some(consumer) = sink.snapshot_consumer(&port) else {
                    anyhow::bail!("native sink input {port} does not support snapshot replacement");
                };
                consumer.replace_snapshot(input).await?;
            } else {
                sink.handle(input).await?;
            }
        }
        RUN => {
            let Component::Service(service) = &mut *component else {
                unreachable!("validated role")
            };
            service.run().await?;
        }
        TRANSACT => {
            let Component::Transactional(step) = &*component else {
                unreachable!("validated role")
            };
            let input = instance.codec.decode(input)?;
            anyhow::ensure!(
                input.changes().schema() == step.transaction_input_schema().descriptor(),
                "native transaction input schema mismatch"
            );
            let context = NativeTransactionContext::new(
                instance.metadata.descriptor.id(),
                transaction.as_ref().expect("validated"),
                &instance.codec,
            );
            let output = step.transform_in_transaction(input, &context).await?;
            anyhow::ensure!(
                output.changes().schema() == step.transaction_output_schema().descriptor(),
                "native transaction output schema mismatch"
            );
            return Ok(instance.codec.encode(&output)?);
        }
        _ => anyhow::bail!("unsupported native operation"),
    }
    Ok(Vec::new())
}

fn bootstrap_input(component: &mut Component) -> anyhow::Result<crate::BootstrapInput<'_>> {
    component
        .transformer_mut()?
        .bootstrap_input()
        .ok_or_else(|| anyhow::anyhow!("transformer does not declare provider-driven bootstrap"))
}

fn durable_output(
    component: &mut Component,
) -> anyhow::Result<&mut dyn crate::NativeDurableOutput> {
    component
        .transformer_mut()?
        .durable_output()
        .ok_or_else(|| anyhow::anyhow!("transformer does not declare durable output"))
}

#[cfg(test)]
mod definition_tests {
    use super::*;
    use drasi_computation_contracts::{GraphChangeCodec, ImplementationIdentity};

    struct SnapshotFactory;

    impl crate::BootstrapFactory for SnapshotFactory {
        fn metadata(&self) -> crate::BootstrapFactoryMetadata {
            crate::BootstrapFactoryMetadata {
                implementation: ImplementationIdentity::try_new("test/snapshot", "1")
                    .expect("constant identity"),
                configuration_version: 1,
                configuration: crate::ConfigSchema::default(),
                source_progress: false,
                independent_state: false,
                pairing: None,
            }
        }

        fn describe(
            &self,
            _: &serde_json::Value,
        ) -> anyhow::Result<crate::BootstrapOutputDescription> {
            Ok(crate::BootstrapOutputDescription {
                completion: crate::BootstrapCompletionKind::Quiescent,
                pairing: None,
                namespace: crate::ElementNamespace::ServedSource,
                identity: None,
            })
        }

        fn create(
            &self,
            _: &CreateRequest,
            _: &crate::BootstrapSession,
            _: Option<crate::NativeSourceProgress>,
        ) -> anyhow::Result<crate::NativeBootstrapProvider> {
            anyhow::bail!("discovery must not construct a snapshot provider")
        }
    }

    fn bootstrap_only() -> anyhow::Result<PluginDefinition> {
        PluginDefinition::new_with_bootstrap(
            "test/bootstrap-only",
            "1",
            Vec::new(),
            vec![Arc::new(SnapshotFactory)],
            vec![GraphChangeCodec::schema()],
        )
    }

    #[test]
    fn bootstrap_only_definitions_keep_real_factory_validation() -> anyhow::Result<()> {
        assert!(PluginDefinition::new("test/empty", "1", Vec::new(), Vec::new()).is_err());
        assert!(PluginDefinition::new_with_bootstrap(
            "test/empty",
            "1",
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .is_err());
        let definition = bootstrap_only()?;
        assert!(definition.metadata.factories.is_empty());
        assert_eq!(definition.bootstrap_metadata.len(), 1);
        definition.bootstrap_metadata[0].validate(&definition.metadata.plugin)?;
        ExportedPlugin::new(definition)?;
        assert!(bootstrap_only()?
            .with_bootstrap_factories(Vec::new())
            .is_err());
        assert!(bootstrap_only()?
            .with_bootstrap_factories(vec![Arc::new(SnapshotFactory), Arc::new(SnapshotFactory),])
            .is_err());
        Ok(())
    }
}
