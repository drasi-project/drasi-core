// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bootstrap providers. Factories construct providers without I/O; the
//! subscriber (a query or another bootstrapping component) owns preparation,
//! snapshot polling, final commit and cleanup.
//!
//! A bootstrap factory is a declared graph component like a source or reaction:
//!
//! - [`BootstrapFactory::describe`] is pure and returns the provider's
//!   [`BootstrapOutputDescription`]: how its sessions complete (quiescent or
//!   durable), the coordination protocol it requires of a paired source, its
//!   element namespace and, when it must match, its element identity. The
//!   Host forwards it unchanged and the graph checks the provider's edge when
//!   it binds.
//! - A provider is either [`QuiescentBootstrapProvider`] (records only) or
//!   [`DurableBootstrapProvider`] (watermarks, completion state, progress),
//!   matching the declared completion; every hook of each is required.
//! - The graph relation supplies the served source and stream
//!   ([`BootstrapSession::served`]) and the requesting query's declared labels
//!   ([`BootstrapSession::labels`]); providers never read them from their own
//!   configuration. A paired provider is created by the source library's
//!   coordinator, which uses the source's own settings.

pub(crate) mod bounded;
pub(crate) mod coordination;

use crate::{
    abi::{self, bootstrap::*},
    config::PublishedSchema,
    services::transaction::RetainedTransaction,
    transport::{self, Failure},
    wire::{self, CreateRequest},
    HostSourceProgress,
};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    decode_bounded_messagepack, encode_bounded_messagepack, validate_bootstrap_state,
    BinaryEnvelopeCodec, BootstrapPreparation, BootstrapSnapshot, BootstrapState,
    BootstrapWatermark, ComponentId, ImplementationIdentity, PluginIdentity, SourceProgressView,
    StreamId,
};
pub use drasi_contracts::{
    BootstrapCompletionKind, BootstrapLabels, BootstrapOutputDescription, BootstrapProtocol,
    ElementIdentity, ElementNamespace,
};
use drasi_core_types::interface::StorageDurability;
use futures::Stream;
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    future::poll_fn,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::Poll,
};

/// Opaque bootstrap state, as a MessagePack binary value.
pub type StateBytes = serde_bytes::ByteBuf;

/// What a bootstrap factory declares: its implementation, configuration,
/// progress binding and pairing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapFactoryMetadata {
    /// The implementation the factory constructs.
    pub implementation: ImplementationIdentity,
    /// The version of the configuration schema.
    pub configuration_version: u32,
    /// The published configuration schema.
    pub configuration: PublishedSchema,
    /// Every configuration field's description, default and supported
    /// values, published to hosts like every factory role's.
    #[serde(default)]
    pub details: crate::config::PublishedDetails,
    /// Whether providers bind the subscriber's source progress.
    pub source_progress: bool,
    /// Opening a fresh provider is an independent, read-only point-in-time
    /// operation. It does not initialize the source or a subscriber.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub independent_state: bool,
    /// The coordination protocol a paired factory requires of the source it
    /// serves. A paired factory's providers are created by that source
    /// library's coordinator through
    /// [`PairedBootstrapFactory::create_with_source_bootstrap`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<BootstrapProtocol>,
    /// The version of the fingerprints the Host computes from the schema's
    /// change marks ([`crate::config::fingerprints`]). Raise it only when the
    /// meaning of the fingerprints changes: a changed version is a state
    /// change of every provider.
    #[serde(default = "default_fingerprint_version")]
    pub fingerprint_version: u32,
}

fn default_fingerprint_version() -> u32 {
    1
}

impl BootstrapFactoryMetadata {
    /// Returns version `1` of the implementation `name` and of its configuration
    /// schema: an unpaired provider without source progress or independent
    /// state. The identity is validated when the plugin definition is built.
    pub fn new(
        name: impl Into<std::sync::Arc<str>>,
        configuration: &crate::config::Schema,
    ) -> Self {
        Self {
            implementation: crate::metadata::implementation(name),
            configuration_version: 1,
            configuration: configuration.published(),
            details: configuration.details(),
            source_progress: false,
            independent_state: false,
            pairing: None,
            fingerprint_version: default_fingerprint_version(),
        }
    }

    /// Sets the version of the fingerprints.
    pub fn with_fingerprint_version(mut self, version: u32) -> Self {
        self.fingerprint_version = version;
        self
    }

    /// Checks the metadata's identity, configuration and declarations.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid or foreign identity, a kind that is not
    /// a bootstrap provider kind, a zero configuration version, an invalid
    /// schema, a key that is not lowerCamelCase, an undescribed field, a
    /// pairing without source progress, or independent state combined with
    /// progress or pairing.
    pub fn validate(&self, plugin: &PluginIdentity) -> anyhow::Result<()> {
        self.implementation.validate()?;
        self.implementation
            .kind_as(drasi_contracts::Role::BootstrapProvider)?;
        anyhow::ensure!(
            self.implementation.plugin.as_ref() == Some(plugin),
            "bootstrap factory plugin provenance mismatch"
        );
        drasi_contracts::check_package_role(
            &plugin.id,
            &self.implementation.name,
            drasi_contracts::Role::BootstrapProvider,
        )?;
        anyhow::ensure!(
            self.configuration_version > 0,
            "invalid bootstrap configuration version"
        );
        self.configuration.validate_definition()?;
        crate::config::ensure_camel_case(&self.configuration)?;
        self.details.validate_schema(&self.configuration)?;
        if let Some(field) = self.details.undescribed_field(&self.configuration) {
            anyhow::bail!(
                "bootstrap factory {} does not describe configuration field {field}",
                self.implementation.name
            );
        }
        anyhow::ensure!(
            self.pairing.is_none() || self.source_progress,
            "a paired bootstrap factory requires the query's actual source progress"
        );
        anyhow::ensure!(
            !self.independent_state || (!self.source_progress && self.pairing.is_none()),
            "independent state reads cannot bind a subscriber's progress or paired handover"
        );
        Ok(())
    }

    /// Checks a factory's declared output against this metadata: the pairing
    /// is the factory's, a paired or progress-bound provider completes
    /// durably, and a paired provider serves its source's namespace.
    pub fn validate_description(
        &self,
        description: &BootstrapOutputDescription,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            description.pairing == self.pairing,
            "bootstrap description pairing differs from the factory's declared pairing"
        );
        anyhow::ensure!(
            matches!(
                description.completion,
                BootstrapCompletionKind::Quiescent | BootstrapCompletionKind::Durable
            ),
            "a bootstrap provider declares a quiescent or durable completion"
        );
        anyhow::ensure!(
            !self.source_progress || description.completion == BootstrapCompletionKind::Durable,
            "a progress-bound bootstrap provider must complete durably"
        );
        anyhow::ensure!(
            !self.independent_state || description.completion == BootstrapCompletionKind::Quiescent,
            "an independent state read requires a read-only quiescent provider"
        );
        anyhow::ensure!(
            self.pairing.is_none() || description.namespace == ElementNamespace::ServedSource,
            "a paired bootstrap provider serves its source's element namespace"
        );
        anyhow::ensure!(
            description.namespace != ElementNamespace::Undeclared,
            "a bootstrap provider declares its element namespace"
        );
        Ok(())
    }

    /// Checks a creation request against the metadata: the implementation,
    /// configuration version, scope identifiers and configuration.
    ///
    /// # Errors
    ///
    /// Returns an error describing the first mismatch.
    pub fn validate_request(&self, request: &CreateRequest) -> anyhow::Result<()> {
        anyhow::ensure!(
            request.implementation == self.implementation
                && request.configuration_version == self.configuration_version,
            "bootstrap implementation/configuration version mismatch"
        );
        if let Some(scope) = &request.scope {
            drasi_contracts::validate_identifier("graph", &scope.graph_id)?;
            drasi_contracts::validate_identifier("instance", &scope.instance_id)?;
        }
        self.configuration.validate(&request.configuration)
    }
}

/// The source whose element namespace a provider serves and the stream its
/// records belong to. The graph relation supplies it: the source whose
/// bootstrap input the provider is connected to, and that source's output
/// stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServedSource {
    /// The served source.
    pub source: ComponentId,
    /// The source's output stream the records belong to.
    pub stream: StreamId,
}

/// What one bootstrap session asks of a provider, from the graph rather than
/// the provider's configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapSession {
    /// The served source, for a provider declaring
    /// [`ElementNamespace::ServedSource`]; `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served: Option<ServedSource>,
    /// The labels the requesting query reads; `None` asks for everything the
    /// provider is configured for. A configured selection is only an upper
    /// bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<BootstrapLabels>,
}

impl BootstrapSession {
    /// Returns a session of a served source and requested labels.
    pub fn new(served: Option<ServedSource>, labels: Option<BootstrapLabels>) -> Self {
        Self { served, labels }
    }

    /// Returns the served source, required by providers declaring
    /// [`ElementNamespace::ServedSource`].
    pub fn served(&self) -> anyhow::Result<&ServedSource> {
        self.served.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "bootstrap provider serves a source's element namespace but no served source \
                 was supplied by its graph relation"
            )
        })
    }

    /// Returns whether the requesting query reads elements labelled `label`.
    pub fn selects(&self, label: &str) -> bool {
        drasi_contracts::labels_select(self.labels.as_ref(), label)
    }

    /// Checks the requested labels.
    ///
    /// # Errors
    ///
    /// Returns an error for too many labels or a label outside its byte bounds.
    pub fn validate(&self) -> anyhow::Result<()> {
        if let Some(labels) = &self.labels {
            labels.validate()?;
        }
        Ok(())
    }
}

/// The bytes the host sends to a bootstrap factory's `create`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapCreateRequest {
    /// The creation request.
    pub request: CreateRequest,
    /// The session the provider serves.
    pub session: BootstrapSession,
}

/// The bytes the host sends to a source coordinator's `open`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBootstrapOpen {
    /// The query to open a provider for.
    pub query: ComponentId,
    /// The labels the query reads; `None` asks for everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<BootstrapLabels>,
    /// A returning query's catch-up request, sent only to a coordinator that
    /// answers them (see
    /// [`crate::PluginSourceBootstrapCoordinator::open_catch_up`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up_after: Option<drasi_contracts::SourceCatchUp>,
}

/// The subscriber a bootstrap provider serves: the instance and graph of the
/// subscriber's scope and the subscriber's ID. The subscriber is any component
/// that bootstraps from the provider (a query, continuous model or reaction).
/// The SDK binds every provider to the subscriber it was created for and
/// refuses any other, so providers implement no check of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriberScope {
    /// The subscriber's DrasiLib instance.
    pub instance_id: String,
    /// The subscriber's graph.
    pub graph_id: String,
    /// The subscriber.
    pub subscriber: ComponentId,
}

impl SubscriberScope {
    /// Returns a subscriber scope.
    pub fn new(
        instance_id: impl Into<String>,
        graph_id: impl Into<String>,
        subscriber: ComponentId,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            graph_id: graph_id.into(),
            subscriber,
        }
    }

    /// Returns the subscriber a provider's create request is for: the request's scope
    /// and ID. Refused when the request has no scope or an invalid scope
    /// identifier; `provider` names the provider in the error.
    pub fn of_request(request: &CreateRequest, provider: &str) -> anyhow::Result<Self> {
        let scope = request
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("{provider} requires subscriber scope"))?;
        drasi_contracts::validate_identifier("instance", &scope.instance_id)?;
        drasi_contracts::validate_identifier("graph", &scope.graph_id)?;
        Ok(Self::new(
            scope.instance_id.clone(),
            scope.graph_id.clone(),
            request.id.clone(),
        ))
    }

    /// Returns the subscriber whose progress is `progress`, in the instance of the
    /// coordinator created by `coordinator`: the scope of a paired provider.
    pub fn of_subscriber(
        coordinator: &CreateRequest,
        progress: &SourceProgressView,
    ) -> anyhow::Result<Self> {
        let scope = coordinator
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("bootstrap coordinator scope is missing"))?;
        Ok(Self::new(
            scope.instance_id.clone(),
            progress.graph_id(),
            progress.component_id().clone(),
        ))
    }

    /// Refuses use by any subscriber but this one; `provider` names the
    /// provider in the error.
    ///
    /// # Errors
    ///
    /// Returns an error for another subscriber.
    pub fn validate(
        &self,
        instance_id: &str,
        graph_id: &str,
        subscriber: &ComponentId,
        provider: &str,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.instance_id == instance_id
                && self.graph_id == graph_id
                && &self.subscriber == subscriber,
            "{provider} belongs to another subscriber"
        );
        Ok(())
    }
}

/// A provider that only streams records: no watermarks, no completion state,
/// no progress binding and always-ready preparation. Every hook is required.
/// The SDK binds it to the subscriber it was created for.
#[async_trait]
pub trait QuiescentBootstrapProvider: Send + Sync {
    /// Opens the snapshot; its watermarks must be empty.
    ///
    /// # Errors
    ///
    /// Returns an error when the snapshot cannot be opened.
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot>;
    /// Finishes asynchronous snapshot cleanup, including owned workers.
    ///
    /// Retain unfinished work on error; the host retries before reuse.
    ///
    /// # Errors
    ///
    /// Returns an error when cleanup is unfinished.
    async fn stop(&self) -> anyhow::Result<()>;
}

/// A provider whose completion establishes a durable handover: source
/// watermarks, completion state and/or the query's source progress. Every
/// hook is required, so a forgotten watermark or completion state is a
/// compile error rather than an empty handover.
#[async_trait]
pub trait DurableBootstrapProvider: Send + Sync {
    /// Returns the subscriber progress reader the provider is bound to, if any. It must be
    /// the reader the factory or coordinator received.
    fn recovery_reader(&self) -> Option<SourceProgressView>;
    /// Establishes readiness before the subscriber decides whether its persisted
    /// state can be reused. `state` is the query-owned bootstrap state when
    /// the query has one.
    async fn prepare(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapPreparation>;
    /// Returns whether the provider requests a prepared snapshot even after the
    /// subscriber completed bootstrap.
    ///
    /// # Errors
    ///
    /// Returns an error when the provider cannot tell.
    fn has_pending_snapshot(&self) -> anyhow::Result<bool>;
    /// Opens the snapshot, using the subscriber's bootstrap state when it has
    /// one.
    ///
    /// # Errors
    ///
    /// Returns an error when the snapshot cannot be opened.
    async fn snapshot(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot>;
    /// Returns the watermarks that become available only after the stream
    /// closes.
    ///
    /// # Errors
    ///
    /// Returns an error when the snapshot cannot be completed.
    async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>>;
    /// Returns the final handover state, committed atomically with the
    /// watermarks.
    ///
    /// # Errors
    ///
    /// Returns an error when the state cannot be produced.
    fn completion_state(&self) -> anyhow::Result<Option<Bytes>>;
    /// Finishes asynchronous snapshot cleanup, including owned workers.
    ///
    /// Retain unfinished work on error; the Host retries before reuse.
    ///
    /// # Errors
    ///
    /// Returns an error when cleanup is unfinished.
    async fn stop(&self) -> anyhow::Result<()>;
}

/// A constructed provider, typed by its declared completion.
#[derive(Clone)]
pub enum PluginBootstrapProvider {
    /// A quiescent provider.
    Quiescent(Arc<dyn QuiescentBootstrapProvider>),
    /// A durable provider.
    Durable(Arc<dyn DurableBootstrapProvider>),
}

impl PluginBootstrapProvider {
    /// Returns the provider's completion kind.
    pub fn completion(&self) -> BootstrapCompletionKind {
        match self {
            Self::Quiescent(_) => BootstrapCompletionKind::Quiescent,
            Self::Durable(_) => BootstrapCompletionKind::Durable,
        }
    }

    /// Returns the progress reader a durable provider is bound to, if any.
    pub fn recovery_reader(&self) -> Option<SourceProgressView> {
        match self {
            Self::Quiescent(_) => None,
            Self::Durable(provider) => provider.recovery_reader(),
        }
    }

    /// Finishes the provider's asynchronous cleanup.
    ///
    /// # Errors
    ///
    /// Returns the provider's error when cleanup is unfinished.
    pub async fn stop(&self) -> anyhow::Result<()> {
        match self {
            Self::Quiescent(provider) => provider.stop().await,
            Self::Durable(provider) => provider.stop().await,
        }
    }
}

/// An unpaired bootstrap factory: a declared graph component whose providers
/// are constructed from their own configuration. A paired factory, whose
/// providers its served source's coordinator opens, is a
/// [`PairedBootstrapFactory`]; the two are published as
/// [`BootstrapFactoryEntry`] variants, so neither can be asked to construct a
/// provider the other way.
pub trait BootstrapFactory: Send + Sync + 'static {
    /// Returns the factory's metadata. It declares no pairing: the plugin
    /// definition refuses an unpaired factory that does.
    fn metadata(&self) -> BootstrapFactoryMetadata;
    /// Returns the provider's declared bootstrap output for one configuration.
    ///
    /// Pure: no I/O, clock or external state. Its pairing must equal the
    /// metadata's (none), and a progress-bound provider completes durably.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid configuration.
    fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<BootstrapOutputDescription>;
    /// Creates a provider for a session.
    ///
    /// Configuration only. A progress binding, when declared, is the actual
    /// subscriber-owned reader; it is not a private checkpoint store. The provider
    /// variant must match the declared completion.
    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> anyhow::Result<PluginBootstrapProvider>;
}

/// One bootstrap factory of a plugin definition, by how its providers are
/// constructed.
#[derive(Clone)]
pub enum BootstrapFactoryEntry {
    /// A factory whose providers are constructed from their configuration.
    Unpaired(Arc<dyn BootstrapFactory>),
    /// A factory whose providers the served source's coordinator opens.
    Paired(Arc<PairedBootstrapFactory>),
}

impl BootstrapFactoryEntry {
    /// Returns the factory's metadata.
    pub fn metadata(&self) -> BootstrapFactoryMetadata {
        match self {
            Self::Unpaired(factory) => factory.metadata(),
            Self::Paired(factory) => factory.metadata(),
        }
    }

    /// Returns the provider's declared bootstrap output for one configuration.
    ///
    /// # Errors
    ///
    /// Returns the factory's refusal of the configuration.
    pub fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<BootstrapOutputDescription> {
        match self {
            Self::Unpaired(factory) => factory.describe(configuration),
            Self::Paired(factory) => factory.describe(configuration),
        }
    }
}

impl From<Arc<dyn BootstrapFactory>> for BootstrapFactoryEntry {
    fn from(factory: Arc<dyn BootstrapFactory>) -> Self {
        Self::Unpaired(factory)
    }
}

impl<F: BootstrapFactory> From<Arc<F>> for BootstrapFactoryEntry {
    fn from(factory: Arc<F>) -> Self {
        Self::Unpaired(factory)
    }
}

impl From<PairedBootstrapFactory> for BootstrapFactoryEntry {
    fn from(factory: PairedBootstrapFactory) -> Self {
        Self::Paired(Arc::new(factory))
    }
}

impl From<Arc<PairedBootstrapFactory>> for BootstrapFactoryEntry {
    fn from(factory: Arc<PairedBootstrapFactory>) -> Self {
        Self::Paired(factory)
    }
}

/// The bootstrap factory of a paired family: its providers are created by the
/// source library's coordinator from the source's own settings, so it takes
/// no configuration. It declares `protocol` and a durable completion in the
/// served source's namespace; the graph refuses it on any source that does
/// not offer the same protocol.
pub struct PairedBootstrapFactory {
    implementation: ImplementationIdentity,
    protocol: BootstrapProtocol,
}

impl PairedBootstrapFactory {
    /// Creates version `1` of the paired bootstrap implementation `name`.
    pub fn new(name: impl Into<std::sync::Arc<str>>, protocol: BootstrapProtocol) -> Self {
        Self {
            implementation: crate::metadata::implementation(name),
            protocol,
        }
    }

    fn description(&self) -> BootstrapOutputDescription {
        BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Durable,
            pairing: Some(self.protocol.clone()),
            namespace: ElementNamespace::ServedSource,
            identity: None,
        }
    }
}

impl PairedBootstrapFactory {
    /// Returns the factory's metadata: no configuration, source progress
    /// and the pairing protocol.
    pub fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata {
            implementation: self.implementation.clone(),
            source_progress: true,
            pairing: Some(self.protocol.clone()),
            ..BootstrapFactoryMetadata::new(
                self.implementation.name.clone(),
                &crate::config::Schema::new([]),
            )
        }
    }

    /// Returns the declared output: a durable completion in the served
    /// source's namespace, paired by the protocol.
    ///
    /// # Errors
    ///
    /// Returns an error for any configuration: the factory takes none.
    pub fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        Ok(self.description())
    }

    /// Creates the provider, opened from the source library's coordinator.
    ///
    /// # Errors
    ///
    /// Returns an error when the source coordinates another protocol or
    /// cannot open the provider.
    pub fn create_with_source_bootstrap(
        &self,
        request: &CreateRequest,
        source: crate::SourceBootstrapPairing,
    ) -> anyhow::Result<crate::PairedBootstrapProvider> {
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        anyhow::ensure!(
            source.metadata().protocol == self.protocol,
            "paired source coordinates {} but this provider requires {}",
            source.metadata().protocol,
            self.protocol
        );
        source.open()
    }
}

/// Encodes a bootstrap payload as bounded named MessagePack.
///
/// # Errors
///
/// Returns an error when it cannot be encoded within
/// [`MAX_CONTROL_BYTES`](abi::bootstrap::MAX_CONTROL_BYTES).
pub fn encode<T: Serialize>(value: &T) -> anyhow::Result<Vec<u8>> {
    Ok(encode_bounded_messagepack(value, MAX_CONTROL_BYTES)?)
}
/// Decodes a bounded named MessagePack bootstrap payload.
///
/// # Errors
///
/// Returns an error for malformed or oversized bytes.
pub fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> anyhow::Result<T> {
    Ok(decode_bounded_messagepack(bytes, MAX_CONTROL_BYTES)?)
}

/// The reply of PREPARE.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepared {
    /// The provider's preparation.
    pub preparation: Preparation,
    /// Whether the provider requests a snapshot even after a completed bootstrap.
    pub pending: bool,
}
/// The wire form of a [`BootstrapPreparation`].
#[derive(Serialize, Deserialize)]
pub enum Preparation {
    /// Ready to serve.
    Ready,
    /// Must discard volatile state and be prepared again.
    RefreshVolatile,
    /// The subscriber must reset.
    ResetRequired,
}
impl From<BootstrapPreparation> for Preparation {
    fn from(value: BootstrapPreparation) -> Self {
        match value {
            BootstrapPreparation::Ready => Self::Ready,
            BootstrapPreparation::RefreshVolatile => Self::RefreshVolatile,
            BootstrapPreparation::ResetRequired => Self::ResetRequired,
        }
    }
}
impl From<Preparation> for BootstrapPreparation {
    fn from(value: Preparation) -> Self {
        match value {
            Preparation::Ready => Self::Ready,
            Preparation::RefreshVolatile => Self::RefreshVolatile,
            Preparation::ResetRequired => Self::ResetRequired,
        }
    }
}

/// The wire form of a [`BootstrapWatermark`].
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watermark {
    /// The stream the watermark belongs to.
    pub stream: StreamId,
    /// The source, for a source-driver watermark.
    pub source_id: Option<ComponentId>,
    /// The stream's logical sequence.
    pub sequence: u64,
    /// The source's own position, for a source-driver watermark.
    pub position: Option<serde_bytes::ByteBuf>,
    /// The producer epoch, for an output snapshot watermark.
    pub producer: Option<drasi_contracts::GraphProducerIdentity>,
}
impl From<BootstrapWatermark> for Watermark {
    fn from(value: BootstrapWatermark) -> Self {
        Self {
            stream: value.stream,
            source_id: value.source_id,
            sequence: value.sequence,
            position: value.position.map(|bytes| bytes.to_vec().into()),
            producer: value.producer,
        }
    }
}
impl From<Watermark> for BootstrapWatermark {
    fn from(value: Watermark) -> Self {
        Self {
            stream: value.stream,
            source_id: value.source_id,
            sequence: value.sequence,
            position: value.position.map(|bytes| bytes.into_vec().into()),
            producer: value.producer,
        }
    }
}
/// The reply of COMPLETE.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completed {
    /// The watermarks the snapshot reached.
    pub watermarks: Vec<Watermark>,
    /// The completion state, if any.
    pub state: Option<serde_bytes::ByteBuf>,
}
impl From<drasi_contracts::BootstrapCompletion> for Completed {
    fn from(value: drasi_contracts::BootstrapCompletion) -> Self {
        Self {
            watermarks: value.watermarks.into_iter().map(Into::into).collect(),
            state: value.state.map(|state| state.to_vec().into()),
        }
    }
}
impl TryFrom<Completed> for drasi_contracts::BootstrapCompletion {
    type Error = anyhow::Error;
    fn try_from(value: Completed) -> anyhow::Result<Self> {
        validate_watermarks(&value.watermarks)?;
        if let Some(state) = &value.state {
            validate_bootstrap_state(state)?;
        }
        Ok(Self {
            watermarks: value.watermarks.into_iter().map(Into::into).collect(),
            state: value.state.map(|state| state.into_vec().into()),
        })
    }
}
/// The reply of SNAPSHOT.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotStarted {
    /// The snapshot's generation, used by NEXT and cancellation.
    pub generation: u64,
    /// The watermarks the snapshot starts at.
    pub watermarks: Vec<Watermark>,
}
/// Checks a set of watermarks: within the count limit, each valid, and at
/// most one per source or stream.
///
/// # Errors
///
/// Returns an error describing the first violation.
pub fn validate_watermarks(values: &[Watermark]) -> anyhow::Result<()> {
    anyhow::ensure!(
        values.len() <= MAX_WATERMARKS,
        "bootstrap watermark limit exceeded"
    );
    let mut keys = std::collections::BTreeSet::new();
    for value in values {
        drasi_contracts::validate_bootstrap_watermark(
            &value.stream,
            value.source_id.as_ref(),
            value.position.as_ref().map(|position| position.as_slice()),
            value.producer.as_ref(),
        )?;
        let key = match &value.source_id {
            Some(source) => drasi_contracts::SourceProgressKey::Source(source.clone()),
            None => drasi_contracts::SourceProgressKey::Stream(value.stream.clone()),
        };
        anyhow::ensure!(keys.insert(key), "duplicate or empty bootstrap watermark");
    }
    Ok(())
}

struct RemoteState {
    requests: RetainedTransaction,
    durability: StorageDurability,
}
impl RemoteState {
    unsafe fn new(raw: *const abi::bootstrap::BootstrapState) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = unsafe { transport::checked_table(raw)? };
        let durability =
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            decode(unsafe { transport::borrowed_bytes(raw.durability, MAX_CONTROL_BYTES)? })?;
        Ok(Self {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            requests: unsafe { RetainedTransaction::new(&raw.requests)? },
            durability,
        })
    }
}
#[async_trait]
impl BootstrapState for RemoteState {
    fn durability(&self) -> StorageDurability {
        self.durability
    }
    async fn read(&self) -> anyhow::Result<Option<Bytes>> {
        let state: Option<serde_bytes::ByteBuf> = self.requests.call(READ_STATE, &()).await?;
        state
            .map(|bytes| {
                validate_bootstrap_state(&bytes)?;
                Ok(bytes.into_vec().into())
            })
            .transpose()
    }
    async fn write(&self, state: Bytes) -> anyhow::Result<()> {
        validate_bootstrap_state(&state)?;
        self.requests
            .call(WRITE_STATE, &serde_bytes::Bytes::new(&state))
            .await
    }
}

type SnapshotStream =
    Pin<Box<dyn Stream<Item = anyhow::Result<drasi_contracts::ChangeEnvelope>> + Send>>;
struct SnapshotSlot {
    generation: u64,
    stream: Option<SnapshotStream>,
    waker: Option<std::task::Waker>,
}
struct Instance {
    execution_scope: crate::telemetry::ExecutionScope,
    provider: PluginBootstrapProvider,
    codec: Arc<BinaryEnvelopeCodec>,
    stream: Mutex<SnapshotSlot>,
    busy: AtomicBool,
    cleanup_required: AtomicBool,
    prepared: AtomicBool,
    reprepare_allowed: AtomicBool,
    started: AtomicBool,
    ended: AtomicBool,
    damaged: AtomicBool,
    reader: Option<SourceProgressView>,
    io: Arc<crate::io_runtime::PluginIo>,
}
impl Instance {
    fn validate_reader(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            match (&self.reader, self.provider.recovery_reader()) {
                (None, None) => true,
                (Some(expected), Some(actual)) => expected.same_owner(&actual),
                _ => false,
            },
            "bootstrap changed its recovery reader"
        );
        Ok(())
    }
    fn cancel(&self, generation: u64) -> anyhow::Result<()> {
        let mut slot = self
            .stream
            .lock_recover_marking(|| self.damaged.store(true, Ordering::Release));
        if generation != 0 && generation != slot.generation {
            return Err(Failure::closed().into());
        }
        self.cleanup_required.store(true, Ordering::Release);
        slot.generation = slot
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("bootstrap generation exhausted"))?;
        let stream = slot.stream.take();
        let waker = slot.waker.take();
        drop(slot);
        if let Some(waker) = waker {
            waker.wake();
        }
        drop(stream);
        Ok(())
    }
    async fn call(
        &self,
        code: u32,
        generation: u64,
        state: Option<RemoteState>,
    ) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(
            code == STOP
                || (!self.cleanup_required.load(Ordering::Acquire)
                    && !self.damaged.load(Ordering::Acquire)),
            "bootstrap requires successful cleanup before reuse"
        );
        match code {
            PREPARE => {
                anyhow::ensure!(
                    !self.prepared.load(Ordering::Acquire)
                        || (self.reprepare_allowed.load(Ordering::Acquire)
                            && !self.started.load(Ordering::Acquire)),
                    "bootstrap already prepared"
                );
                self.validate_reader()?;
                let (preparation, pending) = match &self.provider {
                    // A quiescent provider is always ready and never asks for
                    // a snapshot after a completed bootstrap.
                    PluginBootstrapProvider::Quiescent(_) => (BootstrapPreparation::Ready, false),
                    PluginBootstrapProvider::Durable(provider) => {
                        let state = state.as_ref().map(|state| state as &dyn BootstrapState);
                        let preparation = provider.prepare(state).await?;
                        (preparation, provider.has_pending_snapshot()?)
                    }
                };
                self.validate_reader()?;
                self.reprepare_allowed.store(
                    preparation != BootstrapPreparation::Ready,
                    Ordering::Release,
                );
                self.prepared.store(true, Ordering::Release);
                encode(&Prepared {
                    preparation: preparation.into(),
                    pending,
                })
            }
            SNAPSHOT => {
                anyhow::ensure!(
                    self.prepared.load(Ordering::Acquire) && !self.started.load(Ordering::Acquire),
                    "bootstrap snapshot must follow preparation exactly once"
                );
                let BootstrapSnapshot {
                    changes,
                    watermarks,
                } = match &self.provider {
                    PluginBootstrapProvider::Quiescent(provider) => {
                        let snapshot = provider.snapshot().await?;
                        anyhow::ensure!(
                            snapshot.watermarks.is_empty(),
                            "a quiescent bootstrap provider returned watermarks"
                        );
                        snapshot
                    }
                    PluginBootstrapProvider::Durable(provider) => {
                        let state = state.as_ref().map(|state| state as &dyn BootstrapState);
                        provider.snapshot(state).await?
                    }
                };
                let watermarks: Vec<Watermark> = watermarks.into_iter().map(Into::into).collect();
                validate_watermarks(&watermarks)?;
                let mut slot = self.stream.lock_checked("bootstrap stream")?;
                slot.generation = slot
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("bootstrap generation exhausted"))?;
                let response = encode(&SnapshotStarted {
                    generation: slot.generation,
                    watermarks,
                })?;
                slot.stream = Some(changes);
                self.started.store(true, Ordering::Release);
                Ok(response)
            }
            NEXT => {
                let next = poll_fn(|cx| {
                    let mut stream = match self.stream.lock_checked("bootstrap stream") {
                        Ok(stream) => stream,
                        Err(poisoned) => return Poll::Ready(Err(poisoned.into())),
                    };
                    if generation == 0 || generation != stream.generation {
                        return Poll::Ready(Err(Failure::closed().into()));
                    }
                    let Some(value) = stream.stream.as_mut() else {
                        return Poll::Ready(Err(anyhow::anyhow!("no active bootstrap stream")));
                    };
                    match value.as_mut().poll_next(cx) {
                        Poll::Pending => {
                            stream.waker = Some(cx.waker().clone());
                            Poll::Pending
                        }
                        Poll::Ready(Some(value)) => Poll::Ready(value.map(Some)),
                        Poll::Ready(None) => {
                            stream.stream.take();
                            stream.waker = None;
                            self.ended.store(true, Ordering::Release);
                            Poll::Ready(Ok(None))
                        }
                    }
                })
                .await?;
                let encoded = next
                    .map(|envelope| self.codec.encode(&envelope).map(serde_bytes::ByteBuf::from))
                    .transpose()?;
                wire::encode(&encoded)
            }
            COMPLETE => {
                anyhow::ensure!(
                    self.ended.load(Ordering::Acquire),
                    "bootstrap stream has not completed"
                );
                let (watermarks, state) = match &self.provider {
                    PluginBootstrapProvider::Quiescent(_) => (Vec::new(), None),
                    PluginBootstrapProvider::Durable(provider) => (
                        provider
                            .complete_snapshot()
                            .await?
                            .into_iter()
                            .map(Watermark::from)
                            .collect::<Vec<_>>(),
                        provider.completion_state()?,
                    ),
                };
                validate_watermarks(&watermarks)?;
                if let Some(state) = &state {
                    validate_bootstrap_state(state)?;
                }
                let response = encode(&Completed {
                    watermarks,
                    state: state.map(|bytes| bytes.to_vec().into()),
                })?;
                self.ended.store(false, Ordering::Release);
                Ok(response)
            }
            STOP => {
                self.cancel(0)?;
                self.provider.stop().await?;
                self.prepared.store(false, Ordering::Release);
                self.reprepare_allowed.store(false, Ordering::Release);
                self.started.store(false, Ordering::Release);
                self.ended.store(false, Ordering::Release);
                self.cleanup_required.store(false, Ordering::Release);
                encode(&())
            }
            _ => anyhow::bail!("unsupported bootstrap operation"),
        }
    }
}

struct OperationGuard {
    instance: Arc<Instance>,
    completed: bool,
}
impl OperationGuard {
    /// Reads by `Drop`, which requires cleanup unless the operation completed.
    fn set_completed(&mut self, completed: bool) {
        self.completed = completed;
    }
}
impl Drop for OperationGuard {
    fn drop(&mut self) {
        struct Reset<'a>(&'a AtomicBool);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _reset = Reset(&self.instance.busy);
        if !self.completed {
            // Poisoning prevents reuse even if dropping an ill-behaved stream panics.
            self.instance
                .cleanup_required
                .store(true, Ordering::Release);
            if self.instance.cancel(0).is_err() {
                self.instance.damaged.store(true, Ordering::Release);
            }
        }
    }
}

pub(crate) fn export_provider(
    provider: PluginBootstrapProvider,
    codec: Arc<BinaryEnvelopeCodec>,
    reader: Option<SourceProgressView>,
    io: Arc<crate::io_runtime::PluginIo>,
) -> BootstrapHandle {
    BootstrapHandle {
        state: Box::into_raw(Box::new(Arc::new(Instance {
            execution_scope: crate::telemetry::ExecutionScope::capture()
                .with_context(Default::default()),
            provider,
            codec,
            stream: Mutex::new(SnapshotSlot {
                generation: 0,
                stream: None,
                waker: None,
            }),
            busy: AtomicBool::new(false),
            cleanup_required: AtomicBool::new(false),
            prepared: AtomicBool::new(false),
            reprepare_allowed: AtomicBool::new(false),
            started: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
            reader,
            io,
        })))
        .cast(),
        vtable: &VTABLE,
    }
}
unsafe fn instance<'a>(state: *mut c_void) -> Result<&'a Arc<Instance>, Failure> {
    // SAFETY: callers pass the context of this side's table, which the ABI keeps alive
    // until the release callback; null is refused.
    unsafe { transport::context_ref(state, "bootstrap handle") }
}
static VTABLE: BootstrapVtable = BootstrapVtable {
    header: abi::Header::new::<BootstrapVtable>(),
    release: Some(release),
    begin: Some(begin),
    cancel_snapshot: Some(cancel),
};
unsafe extern "C" fn release(state: *mut c_void) {
    // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state, and
    // the ABI calls release exactly once.
    transport::drop_boundary(|| unsafe { drop(Box::from_raw(state.cast::<Arc<Instance>>())) });
}
unsafe extern "C" fn cancel(state: *mut c_void, generation: u64) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        unsafe { instance(state)? }
            .cancel(generation)
            .map_err(Failure::from)
    })
}
unsafe extern "C" fn begin(
    raw: *mut c_void,
    code: u32,
    generation: u64,
    state: *const abi::bootstrap::BootstrapState,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if out.is_null()
            || !(PREPARE..=STOP).contains(&code)
            || (!state.is_null() && code != PREPARE && code != SNAPSHOT)
            || (code != NEXT && generation != 0)
        {
            return Err(Failure::protocol("invalid bootstrap operation arguments"));
        }

        let state = if state.is_null() {
            None
        } else {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            Some(unsafe { RemoteState::new(state) }.map_err(Failure::from)?)
        };
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let instance = unsafe { instance(raw)? }.clone();
        if code == NEXT {
            let slot = instance
                .stream
                .lock_checked("bootstrap stream")
                .map_err(|poisoned| Failure::failed(poisoned.to_string()))?;
            if generation == 0 || generation != slot.generation || slot.stream.is_none() {
                return Err(Failure::closed());
            }
        }
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Failure::new(abi::status::BUSY, "bootstrap operation already active"))?;
        let mut guard = OperationGuard {
            instance,
            completed: false,
        };
        let runtime = guard.instance.io.runtime()?;
        let scope = guard
            .instance
            .execution_scope
            .with_context(crate::telemetry::ExecutionContext::current());
        let operation = transport::export_operation(
            scope.scope(async move {
                let result = guard
                    .instance
                    .call(code, generation, state)
                    .await
                    .map_err(Failure::from);
                let result = result.and_then(|bytes| {
                    if code != STOP && guard.instance.cleanup_required.load(Ordering::Acquire) {
                        Err(Failure::cancelled())
                    } else {
                        Ok(bytes)
                    }
                });
                guard.set_completed(result.is_ok());
                result
            }),
            Some(runtime),
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_io() -> Arc<crate::io_runtime::PluginIo> {
        Arc::new(crate::io_runtime::PluginIo::new(
            "drasi-bootstrap-provider-test".into(),
            crate::io_runtime::DEFAULT_IO_WORKERS,
        ))
    }

    struct RetryPreparation {
        initial: BootstrapPreparation,
        calls: std::sync::atomic::AtomicUsize,
    }
    #[async_trait]
    impl DurableBootstrapProvider for RetryPreparation {
        fn recovery_reader(&self) -> Option<SourceProgressView> {
            None
        }
        async fn prepare(
            &self,
            _: Option<&dyn BootstrapState>,
        ) -> anyhow::Result<BootstrapPreparation> {
            Ok(if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.initial
            } else {
                BootstrapPreparation::Ready
            })
        }
        fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
            Ok(false)
        }
        async fn snapshot(
            &self,
            _: Option<&dyn BootstrapState>,
        ) -> anyhow::Result<BootstrapSnapshot> {
            Ok(BootstrapSnapshot {
                changes: Box::pin(futures::stream::empty()),
                watermarks: Vec::new(),
            })
        }
        async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>> {
            Ok(Vec::new())
        }
        fn completion_state(&self) -> anyhow::Result<Option<Bytes>> {
            Ok(None)
        }
        async fn stop(&self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// A quiescent provider that (wrongly) returns a watermark.
    struct LeakingWatermark;
    #[async_trait]
    impl QuiescentBootstrapProvider for LeakingWatermark {
        async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
            Ok(BootstrapSnapshot {
                changes: Box::pin(futures::stream::empty()),
                watermarks: vec![BootstrapWatermark {
                    stream: StreamId::try_new("leak/out")?,
                    source_id: None,
                    sequence: 1,
                    position: None,
                    producer: None,
                }],
            })
        }
        async fn stop(&self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn quiescent_provider_is_always_ready_and_cannot_hand_over() -> anyhow::Result<()> {
        let provider = export_provider(
            PluginBootstrapProvider::Quiescent(Arc::new(LeakingWatermark)),
            Arc::new(wire::codec(&[drasi_contracts::GraphChangeCodec::schema()])?),
            None,
            test_io(),
        );
        let prepared: Prepared = invoke(&provider, PREPARE).await?;
        assert_eq!(
            BootstrapPreparation::from(prepared.preparation),
            BootstrapPreparation::Ready
        );
        assert!(!prepared.pending);
        let error = invoke::<SnapshotStarted>(&provider, SNAPSHOT)
            .await
            .err()
            .expect("watermarks are refused")
            .to_string();
        assert!(error.contains("quiescent"), "{error}");
        invoke::<()>(&provider, STOP).await?;
        unsafe { (*provider.vtable).release.expect("fixture release")(provider.state) };
        Ok(())
    }

    #[test]
    fn description_must_match_declared_pairing_and_completion() -> anyhow::Result<()> {
        let protocol = BootstrapProtocol::new("drasi.protocol.test.coordinated", 1);
        let factory =
            PairedBootstrapFactory::new("drasi.bootstrap-provider/test-paired", protocol.clone());
        let metadata = factory.metadata();
        let description = factory.describe(&serde_json::json!({}))?;
        metadata.validate_description(&description)?;
        assert!(
            factory
                .describe(&serde_json::json!({"source": "x"}))
                .is_err(),
            "a paired provider takes no source configuration"
        );
        let mut unpaired = description.clone();
        unpaired.pairing = None;
        assert!(metadata.validate_description(&unpaired).is_err());
        let mut quiescent = description.clone();
        quiescent.completion = BootstrapCompletionKind::Quiescent;
        assert!(metadata.validate_description(&quiescent).is_err());
        let mut own = description;
        own.namespace = ElementNamespace::Own;
        assert!(metadata.validate_description(&own).is_err());
        Ok(())
    }
    async fn invoke<T: serde::de::DeserializeOwned>(
        provider: &BootstrapHandle,
        code: u32,
    ) -> anyhow::Result<T> {
        let mut operation = abi::OperationHandle::null();
        let operation = unsafe {
            transport::take_status((*provider.vtable).begin.expect("fixture callback")(
                provider.state,
                code,
                0,
                std::ptr::null(),
                &mut operation,
            ))?;
            transport::OperationFuture::new(operation)?
        };
        decode(&operation.await?)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bootstrap_non_ready_reprepare_is_allowed_only_before_ready_or_snapshot(
    ) -> anyhow::Result<()> {
        for initial in [
            BootstrapPreparation::RefreshVolatile,
            BootstrapPreparation::ResetRequired,
        ] {
            for snapshot_first in [false, true] {
                let provider = export_provider(
                    PluginBootstrapProvider::Durable(Arc::new(RetryPreparation {
                        initial,
                        calls: std::sync::atomic::AtomicUsize::new(0),
                    })),
                    Arc::new(wire::codec(&[drasi_contracts::GraphChangeCodec::schema()])?),
                    None,
                    test_io(),
                );
                let first: Prepared = invoke(&provider, PREPARE).await?;
                assert_eq!(BootstrapPreparation::from(first.preparation), initial);
                if snapshot_first {
                    let _: SnapshotStarted = invoke(&provider, SNAPSHOT).await?;
                } else {
                    let second: Prepared = invoke(&provider, PREPARE).await?;
                    assert_eq!(
                        BootstrapPreparation::from(second.preparation),
                        BootstrapPreparation::Ready
                    );
                }
                assert!(invoke::<Prepared>(&provider, PREPARE).await.is_err());
                assert!(invoke::<SnapshotStarted>(&provider, SNAPSHOT)
                    .await
                    .is_err());
                invoke::<()>(&provider, STOP).await?;
                let prepared: Prepared = invoke(&provider, PREPARE).await?;
                assert_eq!(
                    BootstrapPreparation::from(prepared.preparation),
                    BootstrapPreparation::Ready
                );
                invoke::<()>(&provider, STOP).await?;
                unsafe { (*provider.vtable).release.expect("fixture release")(provider.state) };
            }
        }
        Ok(())
    }

    #[test]
    fn output_watermark_keeps_its_epoch_and_rejects_mixed_source_positions() -> anyhow::Result<()> {
        use drasi_contracts::{GraphProducerIdentity, OutputCursor};
        let producer = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            ComponentId::try_new("0b751a8f-0746-486a-b991-73ba3c255ca1")?,
            StreamId::try_new("producer/out")?,
            1,
        )?;
        let cursor = OutputCursor::try_new(producer.clone(), 0)?;
        let wire: Watermark = BootstrapWatermark::from_output(&cursor).into();
        validate_watermarks(std::slice::from_ref(&wire))?;
        let decoded: Watermark = decode(&encode(&wire)?)?;
        let mut watermark: BootstrapWatermark = decoded.into();
        watermark.validate()?;
        assert_eq!(watermark.producer.as_ref(), Some(&producer));
        assert_eq!(watermark.sequence, 0);
        watermark.source_id = Some(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000029a")
                .expect("fixture UUID"),
        );
        assert!(watermark.validate().is_err());
        let mixed: Watermark = watermark.into();
        assert!(validate_watermarks(&[mixed]).is_err());
        Ok(())
    }

    #[test]
    fn bootstrap_wire_bounds_and_distinct_checkpoint_namespaces() -> anyhow::Result<()> {
        assert!(validate_bootstrap_state(&[]).is_err());
        validate_bootstrap_state(&vec![255; drasi_contracts::MAX_BOOTSTRAP_STATE_BYTES])?;
        assert!(
            validate_bootstrap_state(&vec![0; drasi_contracts::MAX_BOOTSTRAP_STATE_BYTES + 1])
                .is_err()
        );
        let make = |source_id| Watermark {
            producer: None,
            stream: StreamId::try_new("same").unwrap(),
            source_id,
            sequence: u64::MAX,
            position: Some(vec![0, 255].into()),
        };
        let values = vec![
            make(None),
            make(Some(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000339")
                    .expect("fixture UUID"),
            )),
        ];
        validate_watermarks(&values)?;
        let values: Vec<Watermark> = decode(&encode(&values)?)?;
        assert_eq!(values[1].sequence, u64::MAX);
        assert_eq!(
            values[0].position.as_ref().map(|bytes| bytes.as_slice()),
            Some([0, 255].as_slice())
        );
        assert!(validate_watermarks(&[make(None), make(None)]).is_err());
        assert!(encode(&vec![255u8; MAX_CONTROL_BYTES]).is_err());
        assert!(decode::<Prepared>(&[0xc1]).is_err());
        Ok(())
    }
}
