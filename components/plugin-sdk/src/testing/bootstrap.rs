// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The bootstrap provider kits: [`BootstrapConformance`] for a standalone
//! factory and [`PairedBootstrapConformance`] for a paired one with the
//! source whose coordinator opens its providers.

use std::{collections::BTreeSet, sync::Mutex};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::{
    sync::MutexExt, BootstrapCompletionKind, BootstrapLabels, BootstrapPreparation,
    BootstrapSnapshot, BootstrapState, BootstrapWatermark, CatchUpFailure, ChangeEnvelope,
    ComponentId, ConfigurationRefusal, ElementNamespace, FingerprintChange, GraphChangeCodec,
    SourceCatchUp, SourceProgressView, StreamId,
};
use drasi_core_types::{
    interface::{SourceCheckpoint, StorageDurability},
    models::{Element, SourceChange},
};
use futures::StreamExt;
use serde_json::Value;

use super::{host, step, TestHost, TestSourceProgress};
use crate::{
    wire::CreateRequest, BootstrapFactory, BootstrapFactoryMetadata, BootstrapSession, Factory,
    PairedBootstrapFactory, PluginBootstrapProvider, PluginSourceBootstrapCoordinator,
    ServedSource, SourceBootstrapProgress,
};

/// The subscriber every bootstrap session is for.
const SUBSCRIBER: &str = "3c4f6b52-5a0e-4c2b-9b5e-1d7e8a6f0c21";
/// The served source of a provider in the served source's namespace.
const SERVED: &str = "8d2e4a17-0c6b-4f39-a5d1-7b3e9c2f6a40";

/// What one snapshot of a configuration returns for a session's labels.
#[derive(Debug, Clone)]
pub struct SnapshotExpectation {
    /// The labels the subscriber reads; `None` reads everything configured.
    pub labels: Option<BootstrapLabels>,
    /// The number of records the snapshot holds.
    pub records: usize,
}

/// Subscriber-owned bootstrap state kept in memory.
pub struct TestBootstrapState {
    durability: StorageDurability,
    state: Mutex<Option<Bytes>>,
}

impl TestBootstrapState {
    /// Empty state of a persistent subscriber.
    pub fn persistent() -> Self {
        Self {
            durability: StorageDurability::LOCAL_PROCESS_RESTART,
            state: Mutex::default(),
        }
    }

    /// The state written last.
    pub fn current(&self) -> Option<Bytes> {
        self.state.lock_recover().clone()
    }
}

#[async_trait]
impl BootstrapState for TestBootstrapState {
    fn durability(&self) -> StorageDurability {
        self.durability
    }
    async fn read(&self) -> Result<Option<Bytes>> {
        Ok(self.current())
    }
    async fn write(&self, state: Bytes) -> Result<()> {
        *self
            .state
            .lock_checked("test bootstrap state")
            .map_err(|poisoned| anyhow::anyhow!("{poisoned}"))? = Some(state);
        Ok(())
    }
}

/// A read snapshot: the records, and for a durable provider its
/// completion watermarks and state.
struct Read {
    records: Vec<ChangeEnvelope>,
    watermarks: Vec<BootstrapWatermark>,
}

/// Reads a whole snapshot, checking that each record is on `stream`,
/// numbered from 1 in order, in `namespace` when the provider serves a
/// source, and labelled as `labels` selects.
async fn read(
    snapshot: BootstrapSnapshot,
    stream: Option<&StreamId>,
    namespace: Option<&ComponentId>,
    labels: Option<&BootstrapLabels>,
) -> Result<Read> {
    let mut changes = snapshot.changes;
    let mut records = Vec::new();
    while let Some(record) = step("snapshot record", changes.next()).await? {
        let record = record.context("a snapshot record failed")?;
        let expected = records.len() as u64 + 1;
        ensure!(
            record.system().sequence() == expected,
            "records are numbered from 1 in order: record {expected} has sequence {}",
            record.system().sequence()
        );
        if let Some(stream) = stream {
            ensure!(
                record.system().stream() == stream,
                "records are on the served stream {stream}"
            );
        }
        for change in GraphChangeCodec::decode_changes(&record)? {
            let element = match &change {
                SourceChange::Insert { element }
                | SourceChange::Replace { element }
                | SourceChange::Update { element, .. } => element,
                SourceChange::Delete { .. } | SourceChange::Future { .. } => continue,
            };
            let metadata = match element {
                Element::Node { metadata, .. } | Element::Relation { metadata, .. } => metadata,
            };
            if let Some(source) = namespace {
                ensure!(
                    metadata.reference.namespace.as_ref() == source.as_str(),
                    "records use the served source's namespace"
                );
            }
            if let Some(labels) = labels {
                let requested = match element {
                    Element::Node { .. } => &labels.nodes,
                    Element::Relation { .. } => &labels.relations,
                };
                ensure!(
                    metadata
                        .labels
                        .iter()
                        .any(|label| requested.contains(label.as_ref())),
                    "a record carries only requested labels, got {:?}",
                    metadata.labels
                );
            }
        }
        records.push(record);
    }
    Ok(Read {
        records,
        watermarks: snapshot.watermarks,
    })
}

/// Checks completion watermarks: at most 4,096, at most one per source or
/// stream, each either a source position or an output cursor.
fn check_watermarks(watermarks: &[BootstrapWatermark]) -> Result<()> {
    ensure!(watermarks.len() <= 4096, "at most 4,096 watermarks");
    let mut seen = BTreeSet::new();
    for watermark in watermarks {
        let key = watermark
            .source_id
            .as_ref()
            .map(|source| source.as_str().to_owned())
            .unwrap_or_else(|| watermark.stream.as_str().to_owned());
        ensure!(
            seen.insert(key),
            "at most one watermark per source or stream"
        );
        ensure!(
            watermark.source_id.is_some() != watermark.producer.is_some(),
            "a watermark is a source position or an output cursor, never both"
        );
        if let Some(position) = &watermark.position {
            ensure!(
                position.len() <= 65_536,
                "a position holds at most 65,536 bytes"
            );
        }
    }
    Ok(())
}

/// Runs one session of `provider` to completion: preparation, snapshot,
/// records and, for a durable provider, the completion.
async fn session(
    provider: &PluginBootstrapProvider,
    state: &TestBootstrapState,
    stream: Option<&StreamId>,
    namespace: Option<&ComponentId>,
    labels: Option<&BootstrapLabels>,
) -> Result<Read> {
    match provider {
        PluginBootstrapProvider::Quiescent(provider) => {
            let snapshot = step("snapshot", provider.snapshot()).await??;
            let read = read(snapshot, stream, namespace, labels).await?;
            ensure!(
                read.watermarks.is_empty(),
                "a quiescent provider returns no watermarks"
            );
            Ok(read)
        }
        PluginBootstrapProvider::Durable(provider) => {
            let prepared = step("prepare", provider.prepare(Some(state))).await??;
            ensure!(
                prepared == BootstrapPreparation::Ready,
                "a fresh subscriber's session prepares ready, got {prepared:?}"
            );
            let _ = provider.has_pending_snapshot()?;
            let snapshot = step("snapshot", provider.snapshot(Some(state))).await??;
            let mut read = read(snapshot, stream, namespace, labels).await?;
            read.watermarks
                .extend(step("complete", provider.complete_snapshot()).await??);
            check_watermarks(&read.watermarks)?;
            if let Some(completed) = provider.completion_state()? {
                state.write(completed).await?;
            }
            Ok(read)
        }
    }
}

/// Runs the standalone bootstrap provider scenarios against one factory.
pub struct BootstrapConformance<'a> {
    factory: &'a dyn BootstrapFactory,
    subscriber: ComponentId,
    served: ServedSource,
    host: TestHost,
}

impl<'a> BootstrapConformance<'a> {
    /// Runs against `factory`.
    ///
    /// # Errors
    ///
    /// Returns an error when the factory declares a pairing: a paired kind
    /// runs [`PairedBootstrapConformance`].
    pub fn new(factory: &'a dyn BootstrapFactory) -> Result<Self> {
        ensure!(
            factory.metadata().pairing.is_none(),
            "a paired kind runs PairedBootstrapConformance"
        );
        Ok(Self {
            factory,
            subscriber: ComponentId::try_new(SUBSCRIBER)?,
            served: ServedSource {
                source: ComponentId::try_new(SERVED)?,
                stream: StreamId::try_new("conformance/out")?,
            },
            host: TestHost::default(),
        })
    }

    /// Binds the subscriber's progress from `host`, for a factory that
    /// declares source progress.
    pub fn with_host(mut self, host: TestHost) -> Self {
        self.host = host;
        self
    }

    /// The served source of the sessions, for a provider in its namespace.
    pub fn served(&self) -> &ServedSource {
        &self.served
    }

    fn metadata(&self) -> BootstrapFactoryMetadata {
        self.factory.metadata()
    }

    fn request(&self, configuration: Value, scoped: bool) -> CreateRequest {
        let metadata = self.metadata();
        CreateRequest {
            id: self.subscriber.clone(),
            implementation: metadata.implementation,
            configuration_version: metadata.configuration_version,
            configuration,
            scope: scoped.then(host::scope),
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        }
    }

    fn progress(&self) -> Result<Option<(crate::HostSourceProgress, SourceProgressView)>> {
        if !self.metadata().source_progress {
            return Ok(None);
        }
        let view = self.host.progress_view(&self.subscriber);
        let progress = super::host_source_progress(view)?;
        let reader = progress.reader();
        Ok(Some((progress, reader)))
    }

    fn session(&self, labels: Option<BootstrapLabels>, served: bool) -> BootstrapSession {
        BootstrapSession::new(served.then(|| self.served.clone()), labels)
    }

    fn create(
        &self,
        configuration: Value,
        labels: Option<BootstrapLabels>,
    ) -> Result<(PluginBootstrapProvider, Option<SourceProgressView>)> {
        let description = self.factory.describe(&configuration)?;
        let served = description.namespace == ElementNamespace::ServedSource;
        let progress = self.progress()?;
        let reader = progress.as_ref().map(|(_, reader)| reader.clone());
        let provider = self.factory.create(
            &self.request(configuration, true),
            &self.session(labels, served),
            progress.map(|(progress, _)| progress),
        )?;
        Ok((provider, reader))
    }

    /// Checks the metadata and, for each configuration, the description and
    /// a created provider: the schema is structurally valid, camelCase and
    /// fully described; each description agrees with the metadata; a
    /// created provider has the declared completion and returns the
    /// progress reader it was given, or none.
    pub fn declaration(&self, configurations: &[Value]) -> Result<()> {
        let metadata = self.metadata();
        metadata.configuration.validate_definition()?;
        crate::config::ensure_camel_case(&metadata.configuration)?;
        metadata.details.validate_schema(&metadata.configuration)?;
        if let Some(field) = metadata.details.undescribed_field(&metadata.configuration) {
            anyhow::bail!("every configuration field is described; {field} is not");
        }
        for configuration in configurations {
            metadata.configuration.validate(configuration)?;
            let description = self.factory.describe(configuration)?;
            metadata.validate_description(&description)?;
            let (provider, reader) = self.create(configuration.clone(), None)?;
            ensure!(
                provider.completion() == description.completion,
                "the created provider has the declared completion"
            );
            match (provider.recovery_reader(), reader) {
                (None, None) => {}
                (Some(actual), Some(given)) => ensure!(
                    actual.same_owner(&given),
                    "a durable provider returns the progress reader it was given"
                ),
                _ => anyhow::bail!("a provider returns exactly the progress reader it was given"),
            }
        }
        Ok(())
    }

    /// Checks that each configuration is refused by `describe` and by
    /// `create` alike, and that `describe` names the expected setting.
    pub fn refusals(&self, cases: &[(Value, Option<&str>)]) -> Result<()> {
        for (configuration, setting) in cases {
            let refused = self
                .factory
                .describe(configuration)
                .err()
                .with_context(|| format!("describe must refuse {configuration}"))?;
            if let Some(setting) = setting {
                let field = ConfigurationRefusal::of(&refused).and_then(|r| r.field.clone());
                ensure!(
                    field.as_deref() == Some(*setting),
                    "the refusal of {configuration} names {setting}, not {field:?}: {refused:#}"
                );
            }
            ensure!(
                self.create(configuration.clone(), None).is_err(),
                "create must refuse what describe refuses: {configuration}"
            );
        }
        Ok(())
    }

    /// Checks that the keys the graph relation supplies (`source`, `stream`,
    /// `labels`) are refused in `base`.
    pub fn relation_keys(&self, base: &Value) -> Result<()> {
        for key in ["source", "stream", "labels"] {
            let mut configuration = base.clone();
            configuration
                .as_object_mut()
                .context("a configuration is an object")?
                .insert(key.into(), Value::String("conformance".into()));
            let schema = self.metadata().configuration.validate(&configuration);
            ensure!(
                schema.is_err() || self.factory.describe(&configuration).is_err(),
                "the relation's {key} is not configurable"
            );
        }
        Ok(())
    }

    /// Checks that `create` refuses a request without the subscriber's scope
    /// and, in the served source's namespace, a session without a served
    /// source.
    pub fn session_requirements(&self, configuration: &Value) -> Result<()> {
        let description = self.factory.describe(configuration)?;
        let progress = || Ok::<_, anyhow::Error>(self.progress()?.map(|(progress, _)| progress));
        let served = description.namespace == ElementNamespace::ServedSource;
        ensure!(
            self.factory
                .create(
                    &self.request(configuration.clone(), false),
                    &self.session(None, served),
                    progress()?,
                )
                .is_err(),
            "create refuses a request without the subscriber's scope"
        );
        if served {
            ensure!(
                self.factory
                    .create(
                        &self.request(configuration.clone(), true),
                        &self.session(None, false),
                        progress()?,
                    )
                    .is_err(),
                "create refuses a session without the served source"
            );
        }
        Ok(())
    }

    /// Runs one session per expectation: the snapshot's records are on the
    /// served stream, numbered from 1, in the served source's namespace,
    /// carry only requested labels and number as expected; a quiescent
    /// provider returns no watermarks; a durable one prepares ready and
    /// completes with bounded watermarks. `stop` then succeeds twice, and the
    /// stopped provider serves the same snapshot again.
    pub async fn snapshot(
        &self,
        configuration: Value,
        expectations: &[SnapshotExpectation],
    ) -> Result<()> {
        let served =
            self.factory.describe(&configuration)?.namespace == ElementNamespace::ServedSource;
        let (stream, namespace) = if served {
            (Some(&self.served.stream), Some(&self.served.source))
        } else {
            (None, None)
        };
        for expectation in expectations {
            let (provider, _) = self.create(configuration.clone(), expectation.labels.clone())?;
            let state = TestBootstrapState::persistent();
            let labels = expectation.labels.as_ref();
            let first = session(&provider, &state, stream, namespace, labels).await?;
            ensure!(
                first.records.len() == expectation.records,
                "the snapshot for {labels:?} holds {} records, expected {}",
                first.records.len(),
                expectation.records
            );
            step("stop", provider.stop()).await??;
            step("stop again", provider.stop()).await??;
            let again = session(
                &provider,
                &TestBootstrapState::persistent(),
                stream,
                namespace,
                labels,
            )
            .await?;
            ensure!(
                again.records.len() == expectation.records,
                "a stopped provider serves the same snapshot again"
            );
            step("stop", provider.stop()).await??;
        }
        Ok(())
    }

    /// Drops a snapshot stream after its first record, then checks that
    /// `stop` succeeds and the provider serves a whole snapshot again.
    pub async fn dropped_stream(&self, configuration: Value, records: usize) -> Result<()> {
        let (provider, _) = self.create(configuration, None)?;
        let state = TestBootstrapState::persistent();
        let snapshot = match &provider {
            PluginBootstrapProvider::Quiescent(provider) => {
                step("snapshot", provider.snapshot()).await??
            }
            PluginBootstrapProvider::Durable(provider) => {
                step("prepare", provider.prepare(Some(&state))).await??;
                step("snapshot", provider.snapshot(Some(&state))).await??
            }
        };
        let mut changes = snapshot.changes;
        let _ = step("first record", changes.next()).await?;
        drop(changes);
        step("stop after a dropped stream", provider.stop()).await??;
        let read = session(
            &provider,
            &TestBootstrapState::persistent(),
            None,
            None,
            None,
        )
        .await?;
        ensure!(
            read.records.len() == records,
            "after a dropped stream the provider serves a whole snapshot"
        );
        step("stop", provider.stop()).await??;
        Ok(())
    }

    /// Checks each setting's change class from a table of JSON pointers into
    /// `base`, and that equal configurations have equal fingerprints.
    pub fn changes(&self, base: &Value, cases: &[(&str, Value, FingerprintChange)]) {
        super::assert_bootstrap_changes(self.factory, base, cases);
    }
}

/// Recovered, persistent progress with no saved position and no completed
/// bootstrap: a new subscriber's, or a source port view before its first
/// subscriber completed.
fn fresh() -> drasi_contracts::SourceProgressSnapshot {
    drasi_contracts::SourceProgressSnapshot {
        admitting: true,
        recovered: true,
        persistent: true,
        ..Default::default()
    }
}

/// Runs the paired bootstrap provider scenarios: the paired factory with the
/// source factory whose coordinator opens its providers.
pub struct PairedBootstrapConformance<'a> {
    paired: &'a PairedBootstrapFactory,
    source: &'a dyn Factory,
    source_id: ComponentId,
    subscriber: ComponentId,
}

impl<'a> PairedBootstrapConformance<'a> {
    /// Runs against `paired` and `source`, a source whose ID is `source_id`.
    pub fn new(
        paired: &'a PairedBootstrapFactory,
        source: &'a dyn Factory,
        source_id: &str,
    ) -> Result<Self> {
        Ok(Self {
            paired,
            source,
            source_id: ComponentId::try_new(source_id)?,
            subscriber: ComponentId::try_new(SUBSCRIBER)?,
        })
    }

    fn source_request(&self, configuration: Value) -> CreateRequest {
        super::scoped_request(&self.source.metadata(), &self.source_id, configuration, &[])
    }

    fn coordinator(
        &self,
        configuration: &Value,
        port: &SourceProgressView,
    ) -> Result<std::sync::Arc<dyn PluginSourceBootstrapCoordinator>> {
        self.source
            .bootstrap_coordination()
            .context("a source that coordinates paired providers returns its coordination")?
            .create_bootstrap_coordinator(
                &self.source_request(configuration.clone()),
                SourceBootstrapProgress::Single(port.clone()),
            )
    }

    /// Checks the pairing's declarations: the paired factory takes no
    /// configuration, declares source progress and its protocol, and
    /// describes a durable completion in the served source's namespace; the
    /// source declares coordination with source progress, offers the same
    /// protocol for `configuration`, and its coordinator implements that
    /// protocol and catches up exactly when the offer says so.
    pub async fn declaration(&self, configuration: &Value) -> Result<()> {
        let metadata = self.paired.metadata();
        let protocol = metadata
            .pairing
            .clone()
            .context("a paired factory declares its protocol")?;
        ensure!(
            metadata.source_progress && metadata.configuration.fields.is_empty(),
            "a paired factory binds source progress and takes no configuration"
        );
        let description = self.paired.describe(&Value::Object(Default::default()))?;
        metadata.validate_description(&description)?;
        ensure!(
            description.completion == BootstrapCompletionKind::Durable
                && description.namespace == ElementNamespace::ServedSource,
            "a paired provider completes durably in the served source's namespace"
        );
        ensure!(
            self.paired
                .describe(&serde_json::json!({"conformance": true}))
                .is_err(),
            "a paired kind takes no configuration"
        );
        let services = self.source.metadata().capabilities.services;
        ensure!(
            services.bootstrap_coordination && services.source_progress,
            "the source declares bootstrap coordination with source progress"
        );
        let declaration =
            super::declared_declaration(self.source, &self.source_request(configuration.clone()))?;
        let offer = declaration
            .relations
            .coordination
            .context("the source offers coordination for this configuration")?;
        ensure!(
            offer.protocol == protocol,
            "the source offers the paired factory's protocol"
        );
        let port = TestSourceProgress::port_view(host::GRAPH, &self.source_id).view();
        let coordinator = self.coordinator(configuration, &port)?;
        ensure!(
            coordinator.protocol() == protocol,
            "the coordinator implements the offered protocol"
        );
        ensure!(
            coordinator.catches_up() == offer.catch_up,
            "the coordinator catches up exactly when the offer says so"
        );
        if !coordinator.catches_up() {
            let failure = coordinator
                .open_catch_up(
                    &self.subscriber,
                    self.subscriber_view(),
                    None,
                    &SourceCatchUp::new(self.source_id.clone(), &SourceCheckpoint::new(1, None)),
                )
                .err()
                .context("a coordinator that does not catch up refuses catch-up")?;
            ensure!(
                matches!(
                    failure.downcast_ref::<CatchUpFailure>(),
                    Some(CatchUpFailure::Unsupported)
                ),
                "a coordinator that does not catch up answers Unsupported"
            );
        }
        step("coordinator stop", coordinator.stop()).await??;
        Ok(())
    }

    /// Builds the source through `coordinator`, as the Host does before it
    /// opens the coordinator's providers.
    fn source(
        &self,
        coordinator: &dyn PluginSourceBootstrapCoordinator,
        configuration: &Value,
        port: &SourceProgressView,
    ) -> Result<Box<dyn crate::PluginSource>> {
        let created = coordinator.create_source(
            &self.source_request(configuration.clone()),
            crate::ControlSender::default(),
            crate::SourceBootstrapLiveProgress::Single(port.clone()),
            crate::ServiceBindings::none(),
        )?;
        match created.component {
            crate::Component::Source(source) => Ok(source),
            _ => anyhow::bail!("the coordinator did not create a source"),
        }
    }

    /// The progress of a subscriber that has not bootstrapped yet.
    fn subscriber_view(&self) -> SourceProgressView {
        TestSourceProgress::with_snapshot(host::GRAPH, &self.subscriber, fresh()).view()
    }

    /// Checks the coordinator's construction rules: it builds the source
    /// from its own creation request and refuses another one, and it refuses
    /// progress that is not a subscriber of its source in its graph.
    pub async fn coordinator_rules(&self, configuration: &Value) -> Result<()> {
        let port = TestSourceProgress::port_view(host::GRAPH, &self.source_id).view();
        let coordinator = self.coordinator(configuration, &port)?;
        let own = self.source_request(configuration.clone());
        coordinator
            .create_source(
                &own,
                crate::ControlSender::default(),
                crate::SourceBootstrapLiveProgress::Single(port.clone()),
                crate::ServiceBindings::none(),
            )
            .context("the coordinator builds the source from its own request")?;
        let mut other = own.clone();
        other.id = ComponentId::generate();
        ensure!(
            coordinator
                .create_source(
                    &other,
                    crate::ControlSender::default(),
                    crate::SourceBootstrapLiveProgress::Single(port.clone()),
                    crate::ServiceBindings::none(),
                )
                .is_err(),
            "the coordinator refuses a request that is not its own"
        );
        let foreign = TestSourceProgress::port_view("conformance-other-graph", &self.subscriber);
        ensure!(
            coordinator
                .open(&self.subscriber, foreign.view(), None)
                .is_err(),
            "the coordinator refuses progress of another graph"
        );
        step("coordinator stop", coordinator.stop()).await??;
        Ok(())
    }

    /// Opens one provider per expectation for a subscriber through the
    /// source's coordinator and runs its session: it returns the progress
    /// reader it was given, prepares ready, its records are on the source's
    /// stream in the source's namespace, numbered from 1 and labelled as
    /// requested, and it completes with bounded watermarks. `stop` succeeds,
    /// then the coordinator's.
    pub async fn session(
        &self,
        configuration: &Value,
        expectations: &[SnapshotExpectation],
    ) -> Result<()> {
        let stream = configuration
            .get("stream")
            .and_then(Value::as_str)
            .map(StreamId::try_new)
            .transpose()?;
        let port = TestSourceProgress::with_snapshot(host::GRAPH, &self.source_id, fresh()).view();
        let coordinator = self.coordinator(configuration, &port)?;
        let mut source = self.source(coordinator.as_ref(), configuration, &port)?;
        source
            .initialize(&crate::lifecycle::InitializeContext::new(
                super::contexts::scope("initialize"),
            ))
            .await?;
        for expectation in expectations {
            let view = self.subscriber_view();
            let provider =
                coordinator.open(&self.subscriber, view.clone(), expectation.labels.as_ref())?;
            ensure!(
                provider
                    .recovery_reader()
                    .is_some_and(|reader| reader.same_owner(&view)),
                "a paired provider returns the subscriber's progress reader"
            );
            let provider = PluginBootstrapProvider::Durable(provider);
            let state = TestBootstrapState::persistent();
            let read = session(
                &provider,
                &state,
                stream.as_ref(),
                Some(&self.source_id),
                expectation.labels.as_ref(),
            )
            .await?;
            ensure!(
                read.records.len() == expectation.records,
                "the snapshot for {:?} holds {} records, expected {}",
                expectation.labels,
                read.records.len(),
                expectation.records
            );
            step("stop", provider.stop()).await??;
        }
        step(
            "dispose",
            source.dispose(&super::contexts::dispose(
                crate::lifecycle::DisposeReason::Shutdown,
                crate::lifecycle::StateIntent::Preserve,
                1,
            )?),
        )
        .await??;
        step("coordinator stop", coordinator.stop()).await??;
        Ok(())
    }

    /// Runs the handover as the Host sequences it: the coordinator builds the
    /// source, a subscriber's session runs through the coordinator and its
    /// completion is published in the source's port view, then the source
    /// starts and an event offered through `probe` reaches its output. The
    /// source is then stopped and disposed and the coordinator stopped.
    pub async fn handover(
        &self,
        configuration: &Value,
        probe: &dyn super::SourceProbe,
    ) -> Result<()> {
        use crate::lifecycle::{DisposeReason, StateIntent, StopMode};
        let ports = TestSourceProgress::with_snapshot(host::GRAPH, &self.source_id, fresh());
        let port = ports.view();
        let coordinator = self.coordinator(configuration, &port)?;
        let mut source = self.source(coordinator.as_ref(), configuration, &port)?;
        let view = self.subscriber_view();
        let provider =
            PluginBootstrapProvider::Durable(coordinator.open(&self.subscriber, view, None)?);
        let read = session(
            &provider,
            &TestBootstrapState::persistent(),
            None,
            Some(&self.source_id),
            None,
        )
        .await?;
        step("stop", provider.stop()).await??;
        // The subscriber commits its completion; the graph publishes it in
        // the source's port view.
        let mut committed = fresh();
        committed.ready = true;
        committed.bootstrap_complete = true;
        for watermark in read.watermarks {
            if watermark.source_id.as_ref() == Some(&self.source_id) {
                committed.checkpoints.insert(
                    drasi_contracts::SourceProgressKey::Source(self.source_id.clone()),
                    SourceCheckpoint::new(watermark.sequence, watermark.position),
                );
            }
        }
        ports.publish(committed);
        source
            .initialize(&crate::lifecycle::InitializeContext::new(
                super::contexts::scope("initialize"),
            ))
            .await?;
        step("start", source.start(&mut super::contexts::start())).await??;
        ensure!(
            step("offer", probe.offer(&source.configuration()?)).await?? == super::Offer::Accepted,
            "the handed-over source accepts an offered event"
        );
        ensure!(
            step("next", source.next()).await??.is_some(),
            "an event offered after the handover reaches the source's output"
        );
        step("stop", source.stop(&super::contexts::stop(StopMode::Drain))).await??;
        step(
            "dispose",
            source.dispose(&super::contexts::dispose(
                DisposeReason::Removal,
                StateIntent::Erase,
                1,
            )?),
        )
        .await??;
        step("coordinator stop", coordinator.stop()).await??;
        Ok(())
    }
}
