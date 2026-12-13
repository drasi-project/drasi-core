// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin authoring API: a [`PluginDefinition`] of [`Factory`]
//! implementations and the [`Component`]s they construct. `export_plugin!`
//! exports a definition across the plugin ABI (the `export` module).

use anyhow::Context as _;
use std::sync::Arc;

use crate::{
    abi,
    metadata::{FactoryMetadata, PluginMetadata},
    wire::CreateRequest,
    ControlSender, PluginComponent, PluginControlHandler, PluginReaction as EnvelopeReaction,
    PluginService, PluginSource as EnvelopeSource, PluginTransformer as Transformer,
    TransactionalComponent,
};
use drasi_contracts::{PluginIdentity, Schema};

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
    /// Returns the factory's declarations. Its `configuration` is the published
    /// contract of [`Factory::configuration`].
    fn metadata(&self) -> FactoryMetadata;
    /// Returns the component's configuration: every field with its type, meaning,
    /// default and supported values. Pure and constant.
    fn configuration(&self) -> crate::config::Schema;
    /// Declares the instance this factory would construct from `request`,
    /// without constructing anything: one pure call, a plain function of its
    /// configuration, descriptor and what its bound resources provide. No
    /// construction, I/O or external state.
    ///
    /// It returns the instance's claims, which must stay within the kind's
    /// four lists ([`FactoryMetadata::kind_capabilities`]; a claim outside
    /// them is a defect of the plugin, refused as such), its relational facts
    /// and, optionally, its fingerprints. Without fingerprints the SDK
    /// computes them from the schema's change marks
    /// ([`crate::config::fingerprints`]), so most factories leave them out.
    ///
    /// It also applies the factory's own rules that its schema cannot
    /// express (for example which `startFrom` values this kind accepts): the
    /// configuration parsing and validation [`Factory::create`] runs, minus
    /// construction. A refusal names its setting with a
    /// [`drasi_contracts::ConfigurationRefusal`] in the error's chain;
    /// otherwise it refuses the configuration as a whole. The values at
    /// `request.unresolved` are placeholders for secrets, and a declaration
    /// may not depend on them. The host has already checked the
    /// configuration against the factory's schema, and calls this before it
    /// commits a change that adds or updates a component and before it
    /// constructs one.
    fn declare(
        &self,
        request: &crate::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration>;
    /// Pure opt-in to implemented evaluator/phase instrumentation, queried only
    /// through the telemetry table; it does not change the factory metadata.
    fn supports_query_instrumentation(&self) -> bool {
        false
    }
    /// Returns the factory planner, present exactly when `Capabilities::update_modes`
    /// is nonempty.
    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        None
    }
    /// Returns the endpoint inspection for activation credentials, present exactly when
    /// `HostServices::activation_credentials` is declared.
    fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
        None
    }
    /// Returns the source/bootstrap coordinator constructor, present exactly when
    /// `HostServices::bootstrap_coordination` is declared.
    fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
        None
    }
    /// Returns the inventory of the external state this kind's components
    /// own, present exactly when `Capabilities::owned_state_inventory` is
    /// declared.
    fn owned_state_inventory(&self) -> Option<&dyn OwnedStateInventory> {
        None
    }
    /// Creates the component: the single configuration-only constructor. `services` carries every
    /// Host service bound to this construction together; the SDK binds only
    /// services `Capabilities::services` declares and always binds the
    /// required ones. When `request.update_directive` is set, carry that
    /// accepted reconstruction intent into the new object, or reject it. Do
    /// not silently substitute state deletion, a reset configuration flag or
    /// ordinary initial creation. Actual I/O remains in lifecycle/processing.
    ///
    /// A source whose bootstrap coordinator is bound is constructed by that
    /// coordinator (`PluginSourceBootstrapCoordinator::create_source`) with
    /// the same progress binding, not by this method.
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent>;
}

/// The inventory of external state a kind's components own outside the Host
/// (a replication slot, journal tables, cursor rows, a file), keyed by
/// component ID, for orphan pruning: the Host asks it with the settings of a
/// live component of the kind, because only those reach the external
/// system, and erases what it lists.
///
/// Both operations use the external system as the component's erasing
/// Dispose does, with the live component's settings, and are idempotent.
/// `erase` removes state the way that Dispose does; reuse its code.
#[async_trait::async_trait]
pub trait OwnedStateInventory: Send + Sync {
    /// The orphaned state `component`'s settings reach: the state of
    /// `query.candidates` (components DrasiLib knows held state and no
    /// longer exist), and, for a kind that can tell its graph's state from
    /// another graph's, any other state of its graph that no component in
    /// `query.live` owns. Never state of a live component.
    async fn list(
        &self,
        component: &CreateRequest,
        query: &drasi_contracts::OwnedStateQuery,
    ) -> anyhow::Result<Vec<drasi_contracts::OwnedStateEntry>>;

    /// Erases one entry [`Self::list`] returned.
    async fn erase(
        &self,
        component: &CreateRequest,
        entry: &drasi_contracts::OwnedStateEntry,
    ) -> anyhow::Result<()>;
}

/// Pure factory planner: assessment of current/proposed configuration for one
/// component. Used for Replace, for unconstructed components and when no
/// instance management exists. Never construct/activate an object, perform I/O
/// or consult mutable external state. Return `Assessment::Unsupported` for
/// changes the factory cannot safely describe. Core separately validates
/// actual data boundaries.
pub trait UpdatePlanner: Send + Sync {
    /// Assesses a proposed configuration change for one component.
    ///
    /// # Errors
    ///
    /// Returns an error when the request cannot be assessed.
    fn assess(
        &self,
        request: &crate::wire::UpdateRequest,
    ) -> anyhow::Result<crate::lifecycle::Assessment>;
}

/// Pure configuration inspection naming the endpoint activation credentials
/// are acquired for: no provider lookup or network I/O. Must permit omitted
/// literal auth because the Host binds an actual provider.
pub trait ActivationCredentialEndpoint: Send + Sync {
    /// Returns the endpoint that activation credentials are acquired for, read
    /// from the request's configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration does not name an endpoint.
    fn activation_credential_context(
        &self,
        request: &CreateRequest,
    ) -> anyhow::Result<crate::ActivationCredentialContext>;
}

/// Creates a source's bootstrap coordinator from its progress owners.
pub trait SourceBootstrapCoordination: Send + Sync {
    /// Creates the bootstrap coordinator of the source described by `request`.
    ///
    /// # Errors
    ///
    /// Returns an error when the coordinator cannot be created.
    fn create_bootstrap_coordinator(
        &self,
        request: &CreateRequest,
        progress: crate::SourceBootstrapProgress,
    ) -> anyhow::Result<Arc<dyn crate::PluginSourceBootstrapCoordinator>>;
}

/// Every Host service bound to one construction, delivered together. Each is
/// present only when the factory declares it in `Capabilities::services` and
/// the graph bound it; a required service (indexed processing) is always
/// present when declared.
#[derive(Default)]
#[non_exhaustive]
pub struct ServiceBindings {
    /// Source progress, for a source.
    pub source_progress: Option<crate::HostSourceProgress>,
    /// Source admission, for a source that admits client inputs.
    pub admission: Option<crate::HostAdmission>,
    /// Reads of other components' output snapshots.
    pub output_snapshots: Option<crate::HostOutputSnapshots>,
    /// Indexed processing, for a transformer that declares it.
    pub processing: Option<crate::HostProcessing>,
    /// On-demand credentials from the bound identity resource.
    pub credentials: Option<crate::providers::identity::CredentialService>,
    /// Durable component state.
    pub state: Option<crate::ComponentStateService>,
}

impl ServiceBindings {
    /// No bound services.
    pub fn none() -> Self {
        Self::default()
    }
    /// Sets the source progress service.
    pub fn with_source_progress(mut self, progress: crate::HostSourceProgress) -> Self {
        self.source_progress = Some(progress);
        self
    }
    /// Sets the source admission service.
    pub fn with_admission(mut self, admission: crate::HostAdmission) -> Self {
        self.admission = Some(admission);
        self
    }
    /// Sets the output snapshot read service.
    pub fn with_output_snapshots(mut self, snapshots: crate::HostOutputSnapshots) -> Self {
        self.output_snapshots = Some(snapshots);
        self
    }
    /// Sets the indexed processing service.
    pub fn with_processing(mut self, processing: crate::HostProcessing) -> Self {
        self.processing = Some(processing);
        self
    }
    /// Sets the on-demand credential service.
    pub fn with_credentials(
        mut self,
        credentials: crate::providers::identity::CredentialService,
    ) -> Self {
        self.credentials = Some(credentials);
        self
    }
    /// Sets the component state service.
    pub fn with_state(mut self, state: crate::ComponentStateService) -> Self {
        self.state = Some(state);
        self
    }
    /// Returns the declared services this binding set uses.
    pub(crate) fn check(
        &self,
        services: &crate::HostServices,
        indexed_processing: bool,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.source_progress.is_none() || services.source_progress,
            "factory does not declare source progress"
        );
        anyhow::ensure!(
            self.admission.is_none() || services.source_admission,
            "factory does not declare source admission"
        );
        anyhow::ensure!(
            self.output_snapshots.is_none() || services.output_snapshot_reads,
            "factory does not declare output snapshot reads"
        );
        anyhow::ensure!(
            self.credentials.is_none() || services.credentials,
            "factory does not declare on-demand credentials"
        );
        anyhow::ensure!(
            self.state.is_none() || services.component_state,
            "factory does not declare component state"
        );
        anyhow::ensure!(
            self.processing.is_some() == indexed_processing,
            "transformer requires exactly its declared indexed processing binding"
        );
        Ok(())
    }
}

/// A constructed component, by kind.
pub enum Component {
    /// A source.
    Source(Box<dyn EnvelopeSource>),
    /// A transformer.
    Transformer(Box<dyn Transformer>),
    /// A transformer that commits its effects with its input's transaction.
    Transactional(Box<dyn TransactionalComponent>),
    /// A reaction.
    Reaction(Box<dyn EnvelopeReaction>),
    /// A reaction that reports delivery of each input.
    DeliveryReaction(Box<dyn crate::PluginDeliveryReaction>),
    /// A delivery reaction that commits its effects with its input's
    /// transaction.
    TransactionalDeliveryReaction(Box<dyn crate::PluginTransactionalDeliveryReaction>),
    /// A service.
    Service(Box<dyn PluginService>),
}
impl Component {
    pub(crate) fn base(&self) -> &dyn PluginComponent {
        match self {
            Self::Source(value) => value.as_ref(),
            Self::Transformer(value) => value.as_ref(),
            Self::Transactional(value) => value.as_ref(),
            Self::Reaction(value) => value.as_ref(),
            Self::DeliveryReaction(value) => value.as_ref(),
            Self::TransactionalDeliveryReaction(value) => value.as_ref(),
            Self::Service(value) => value.as_ref(),
        }
    }
    pub(crate) fn base_mut(&mut self) -> &mut dyn PluginComponent {
        match self {
            Self::Source(value) => value.as_mut(),
            Self::Transformer(value) => value.as_mut(),
            Self::Transactional(value) => value.as_mut(),
            Self::Reaction(value) => value.as_mut(),
            Self::DeliveryReaction(value) => value.as_mut(),
            Self::TransactionalDeliveryReaction(value) => value.as_mut(),
            Self::Service(value) => value.as_mut(),
        }
    }
    pub(crate) fn transformer(&self) -> Option<&dyn Transformer> {
        match self {
            Self::Transformer(value) => Some(value.as_ref()),
            Self::Transactional(value) => Some(value.as_ref()),
            _ => None,
        }
    }
    pub(crate) fn transformer_mut(&mut self) -> anyhow::Result<&mut dyn Transformer> {
        match self {
            Self::Transformer(value) => Ok(value.as_mut()),
            Self::Transactional(value) => Ok(value.as_mut()),
            _ => anyhow::bail!("component is not a transformer"),
        }
    }
}

/// What [`Factory::create`] returns: the component and its optional control
/// handler.
pub struct CreatedComponent {
    /// The component.
    pub component: Component,
    /// The handler of the control messages it receives, if any.
    pub control_handler: Option<Arc<dyn PluginControlHandler>>,
}
impl From<Component> for CreatedComponent {
    fn from(component: Component) -> Self {
        Self {
            component,
            control_handler: None,
        }
    }
}

/// Everything a plugin library publishes: its identity, component factories,
/// data schemas, bootstrap and provider factories, and presentation.
///
/// Export it with [`export_plugin!`](crate::export_plugin).
pub struct PluginDefinition {
    pub(crate) metadata: PluginMetadata,
    pub(crate) factories: Vec<Arc<dyn Factory>>,
    pub(crate) schemas: Vec<Arc<Schema>>,
    pub(crate) bootstrap_factories: Vec<Arc<dyn crate::BootstrapFactory>>,
    pub(crate) bootstrap_metadata: Vec<crate::BootstrapFactoryMetadata>,
    pub(crate) providers: Vec<crate::providers::ProviderFactory>,
    pub(crate) provider_metadata: Vec<crate::metadata::ProviderFactoryMetadata>,
    pub(crate) configurations: crate::config::DetailsManifest,
    pub(crate) io_workers: Option<std::num::NonZeroUsize>,
    pub(crate) info: crate::metadata::info::PluginInfo,
}
impl PluginDefinition {
    /// Creates a library of component factories.
    ///
    /// `id` and `version` identify the plugin; `schemas` are the data schemas
    /// the factories' components use.
    ///
    /// # Errors
    ///
    /// Returns an error when there are no factories, a factory's declarations
    /// are invalid or conflict, or two factories share an identity.
    pub fn new(
        id: impl Into<Arc<str>>,
        version: impl Into<Arc<str>>,
        factories: Vec<Arc<dyn Factory>>,
        schemas: Vec<Arc<Schema>>,
    ) -> anyhow::Result<Self> {
        Self::new_with_bootstrap(id, version, factories, Vec::new(), schemas)
    }

    /// Constructs a complete library, including bootstrap-only libraries without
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
            "plugin has no component or bootstrap factories"
        );
        Self::build(id, version, factories, schemas)?.with_bootstrap_factories(bootstrap_factories)
    }

    /// Constructs a library that only publishes provider factories (secret
    /// stores, identity providers or in-process index providers).
    pub fn new_with_providers(
        id: impl Into<Arc<str>>,
        version: impl Into<Arc<str>>,
        providers: Vec<crate::providers::ProviderFactory>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !providers.is_empty(),
            "plugin has no component, bootstrap or provider factories"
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
                        "factory declared conflicting plugin provenance"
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
        // The published lists carry what their claims imply by the laws of
        // the set, so every reader sees the same lists.
        let mut metadata = metadata;
        for factory in &mut metadata.factories {
            factory.kind_capabilities = factory.kind_capabilities.with_laws();
        }
        for (factory, metadata) in factories.iter().zip(&metadata.factories) {
            validate_declared_implementations(factory.as_ref(), metadata).with_context(|| {
                format!(
                    "factory {} is inconsistent with its declaration",
                    metadata.implementation.name
                )
            })?;
        }
        let configurations = crate::config::DetailsManifest {
            version: abi::configuration::VERSION,
            factories: factories
                .iter()
                .zip(&metadata.factories)
                .map(|(factory, metadata)| -> anyhow::Result<_> {
                    let configuration = factory.configuration();
                    configuration.validate().with_context(|| {
                        format!(
                            "factory {} declares an invalid configuration",
                            metadata.implementation.name
                        )
                    })?;
                    anyhow::ensure!(
                        configuration.published() == metadata.configuration,
                        "factory {} publishes a configuration in its metadata that differs from its declared configuration",
                        metadata.implementation.name
                    );
                    let details = configuration.details();
                    if let Some(field) = details.undescribed_field(&metadata.configuration) {
                        anyhow::bail!(
                            "factory {} does not describe configuration field {field}",
                            metadata.implementation.name
                        );
                    }
                    Ok(crate::config::FactoryDetails {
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
            info: crate::metadata::info::PluginInfo::default(),
        })
    }
    /// Publishes bootstrap factories, replacing any published before. Each
    /// declaration is validated with this plugin's provenance.
    ///
    /// # Errors
    ///
    /// Returns an error when the library would publish no factories at all, a
    /// declaration is invalid or names another plugin, or two bootstrap
    /// factories share an identity.
    pub fn with_bootstrap_factories(
        mut self,
        factories: Vec<Arc<dyn crate::BootstrapFactory>>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !self.factories.is_empty() || !factories.is_empty() || !self.providers.is_empty(),
            "plugin has no component or bootstrap factories"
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

    /// Publishes provider factories, replacing any published before. Each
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
            "plugin has no component, bootstrap or provider factories"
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
                metadata.kind_capabilities = metadata.kind_capabilities.with_laws();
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

    /// Requests this many worker threads for the plugin's own I/O runtime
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

    /// Returns the plugin's identity and component factory declarations.
    pub fn metadata(&self) -> &PluginMetadata {
        &self.metadata
    }

    /// Returns the published provider declarations, in registration order.
    pub fn provider_metadata(&self) -> &[crate::metadata::ProviderFactoryMetadata] {
        &self.provider_metadata
    }

    /// Returns the presentation and build provenance published through the optional
    /// `info-v1` extension.
    pub fn info(&self) -> &crate::metadata::info::PluginInfo {
        &self.info
    }

    /// Sets the plugin's presentation (display name, description, icon).
    pub fn with_presentation(
        mut self,
        presentation: crate::metadata::info::Presentation,
    ) -> anyhow::Result<Self> {
        presentation.validate()?;
        self.info.presentation = Some(presentation);
        Ok(self)
    }

    /// Sets or replaces the presentation of one declared component, bootstrap or
    /// provider factory, selected by its unambiguous implementation name or
    /// its implementation identity. Declare the factory first.
    pub fn with_factory_presentation(
        mut self,
        factory: impl Into<crate::metadata::info::FactoryReference>,
        presentation: crate::metadata::info::Presentation,
    ) -> anyhow::Result<Self> {
        presentation.validate()?;
        let implementation = factory.into().resolve(self.declared_implementations())?;
        self.info
            .set_factory_presentation(implementation, presentation);
        Ok(self)
    }

    /// Replaces the build provenance (by default, the SDK build's own).
    pub fn with_build_info(
        mut self,
        build: crate::metadata::info::BuildInfo,
    ) -> anyhow::Result<Self> {
        build.validate()?;
        self.info.build = build;
        Ok(self)
    }

    /// Every declared component, bootstrap and provider factory identity.
    pub(crate) fn declared_implementations(
        &self,
    ) -> impl Iterator<Item = &drasi_contracts::ImplementationIdentity> {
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

    /// Returns whether the definition publishes nothing that crosses the ABI.
    pub fn is_empty(&self) -> bool {
        self.factories.is_empty()
            && self.bootstrap_factories.is_empty()
            && self.providers.is_empty()
    }

    /// Takes out the in-process index providers, with their declarations, so a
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

/// Asks `factory` to declare the instance of `request` and checks its
/// answer as the SDK does at every declaration: an error of the factory is
/// a refusal of the configuration (at the setting a
/// [`drasi_contracts::ConfigurationRefusal`] in its chain names); a
/// declaration inconsistent with the descriptor, a claim outside the kind's
/// four lists, or fingerprints of another version are defects of the
/// plugin and returned as errors. Fingerprints the factory leaves out are
/// computed from the schema's change marks ([`crate::config::fingerprints`]).
///
/// # Errors
///
/// Returns the plugin's defect, naming the kind, the site and the
/// capability.
pub fn checked_declaration(
    factory: &dyn Factory,
    metadata: &FactoryMetadata,
    request: &crate::wire::DeclareRequest,
) -> anyhow::Result<crate::wire::DeclareResponse> {
    let kind = &metadata.implementation.name;
    let mut declaration = match factory.declare(request) {
        Ok(declaration) => declaration,
        Err(error) => {
            return Ok(crate::wire::DeclareResponse::Refused(
                drasi_contracts::ConfigurationRefusal::from_error(&error),
            ))
        }
    };
    declaration
        .validate(&request.descriptor)
        .with_context(|| format!("kind {kind} declares an inconsistent instance"))?;
    metadata
        .kind_capabilities
        .admits(&declaration.claims(), &metadata.kind_sites())
        .with_context(|| format!("kind {kind} declares a claim outside its lists"))?;
    metadata
        .relays_starting_state(&declaration)
        .with_context(|| format!("kind {kind} declares a relay it does not project"))?;
    match &declaration.fingerprints {
        Some(fingerprints) => anyhow::ensure!(
            fingerprints.version == metadata.fingerprint_version,
            "kind {kind} declares fingerprints of version {} but its fingerprint version is {}",
            fingerprints.version,
            metadata.fingerprint_version
        ),
        None => {
            declaration.fingerprints = Some(crate::config::fingerprints(
                &metadata.configuration,
                metadata.fingerprint_version,
                &request.request.configuration,
                &request.unresolved,
            ))
        }
    }
    Ok(crate::wire::DeclareResponse::Declared(declaration))
}

/// Checks that the factory-level implementations a declaration requires are
/// present exactly when declared, so a library claiming a capability it does not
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
        (
            "an owned-state inventory (owned_state_inventory)",
            capabilities.owned_state_inventory,
            factory.owned_state_inventory().is_some(),
        ),
    ] {
        anyhow::ensure!(
            declared == implemented,
            "{name} is {} but its implementation is {}",
            if declared { "declared" } else { "not declared" },
            if implemented { "present" } else { "missing" }
        );
    }
    anyhow::ensure!(
        !capabilities.owned_state_inventory || capabilities.erases_owned_state,
        "an owned-state inventory requires erases_owned_state: pruning erases what deletion erases"
    );
    Ok(())
}
