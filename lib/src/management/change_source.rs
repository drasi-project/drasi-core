// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `drasi.source/configuration-changes` source (specification 7.6): it
//! publishes each committed configuration change as one change set
//! ([`ConfigurationChange::to_change_set`]).
//!
//! It reads the configuration store's journal and keeps no copy of the
//! configuration. A change set is numbered by the revision its change
//! produces, which is also its position: the source wakes when the
//! configuration owner adopts a committed revision and publishes the
//! journaled changes after the last revision it published. Its output's
//! current state is the committed configuration at a revision, and its
//! retained history is the journal, so a subscriber starts from either and
//! then follows the live changes after that revision, missing and
//! repeating none.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use drasi_contracts::configuration_change::{
    publication::{configuration_elements, Publication},
    ConfigurationChange,
};
use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    ChangeEnvelope, ChangeOrdering, ElementImage, GraphProducerIdentity, GraphProducerProgress,
    OutputCursor, OutputReadError, OutputReaders, OutputReplay, OutputSnapshot, ReplayProvider,
    SnapshotProvider, SystemMetadata,
};
use tokio::sync::watch;

use super::{CommittedConfiguration, ConfigurationSession, ManagementError};
use crate::graph::{
    Component, ComponentCreationError, ComponentDescriptor, ComponentFactory, ComponentId,
    ComponentRole, ComponentSpecification, ConfigurationField, ConfigurationSchema,
    ConfigurationType, ConfigurationValue, ConstructedComponent, ConstructionContext,
    FactoryDescriptor, GraphChangeCodec, ImplementationIdentity, OutputEnvelope, PipeRequirements,
    PortDescriptor, PortDirection, PortId, ResourcePurpose, ResourceRequirement, Source, StreamId,
};

/// The kind of the configuration-changes source.
pub const CONFIGURATION_CHANGES_KIND: &str = "drasi.source/configuration-changes";

const OUTPUT: &str = "out";

/// Read access to an instance's journal of configuration changes: the
/// configuration store and the committed revisions the configuration owner
/// adopts. DrasiLib builds it for a `configurationJournal` entry.
#[derive(Clone)]
pub(crate) struct ConfigurationJournal {
    store: Arc<dyn ConfigurationSession>,
    committed: watch::Receiver<CommittedConfiguration>,
    /// Whether the store keeps the configuration and its journal across a
    /// restart.
    durable: bool,
}

impl ConfigurationJournal {
    pub(crate) fn new(
        store: Arc<dyn ConfigurationSession>,
        committed: watch::Receiver<CommittedConfiguration>,
        durable: bool,
    ) -> Self {
        Self {
            store,
            committed,
            durable,
        }
    }

    fn revision(&self) -> u64 {
        self.committed.borrow().revision
    }

    /// The resource of this journal, which provides `persistence` exactly
    /// when its store keeps the journal across a restart.
    pub(crate) fn resource(self) -> crate::graph::ResourceHandle {
        let durable = self.durable;
        crate::graph::ResourceHandle::new(ResourcePurpose::Inspection, Arc::new(self))
            .with_persistence(durable)
    }
}

/// The declaration of a configuration-changes source: its output gives a
/// new subscriber the current configuration (`startingState`), and carries a
/// durable producer identity with `replay` when its journal is durable
/// (it then provides `persistence`), a volatile one otherwise.
fn declaration(
    descriptor: &ComponentDescriptor,
    durable: bool,
) -> drasi_contracts::InstanceDeclaration {
    drasi_contracts::InstanceDeclaration::origin_outputs(descriptor, durable).providing(
        drasi_contracts::Claim::output(
            drasi_contracts::Capability::StartingState,
            PortId::output(),
        ),
    )
}

/// What a source and its subscribers share: the journal, the output's identity
/// and the revision its live changes start after.
struct Output {
    journal: ConfigurationJournal,
    /// The output's identity, from start: with the incarnation the graph
    /// assigned it, which a durable journal's output keeps in the
    /// configuration store beside the journal.
    producer: Mutex<Option<GraphProducerIdentity>>,
    instance_id: String,
    graph_id: String,
    source: ComponentId,
    stream: StreamId,
    /// The revision the live changes start after: the committed revision
    /// when the source started or its state was first read, whichever came
    /// first, so no subscriber's starting state is newer than it.
    origin: Mutex<Option<u64>>,
}

impl Output {
    fn publication(&self) -> Publication<'_> {
        Publication {
            instance_id: &self.instance_id,
            graph_id: &self.graph_id,
            source: &self.source,
        }
    }

    /// The live changes start after the origin, which is no later than
    /// `revision`.
    fn origin(&self, revision: u64) -> u64 {
        *self.origin.lock_recover().get_or_insert(revision)
    }

    fn producer(&self) -> anyhow::Result<GraphProducerIdentity> {
        self.producer.lock_recover().clone().ok_or_else(|| {
            anyhow::anyhow!("the source has not started: its output has no incarnation")
        })
    }

    fn cursor(&self, revision: u64) -> Result<OutputCursor, OutputReadError> {
        OutputCursor::try_new(self.producer().map_err(failed)?, revision)
    }

    /// `change` as one envelope numbered by its revision, which is also its
    /// position.
    fn envelope(&self, change: &ConfigurationChange) -> anyhow::Result<ChangeEnvelope> {
        let changes = change.to_change_set(&self.publication(), &self.stream)?;
        let system = SystemMetadata::new(self.stream.clone(), change.revision)
            .with_timestamp(chrono::Utc::now())
            .with_ordering(ChangeOrdering::ProducerSequence)
            .with_source_position(bytes::Bytes::copy_from_slice(
                &change.revision.to_be_bytes(),
            ));
        let mut envelope = ChangeEnvelope::new(
            drasi_contracts::emission_id(&self.stream, change.revision)?,
            changes,
            system,
        );
        GraphProducerProgress::annotate(&mut envelope, &self.producer()?, change.revision)?;
        Ok(envelope)
    }

    /// The journaled changes after `after`, through `head`.
    async fn changes(&self, after: u64, head: u64) -> anyhow::Result<Vec<ConfigurationChange>> {
        let mut changes = self.journal.store.configuration_changes(after).await?;
        changes.retain(|change| change.revision <= head);
        Ok(changes)
    }
}

fn failed(error: impl Into<anyhow::Error>) -> OutputReadError {
    OutputReadError::Failed(error.into())
}

#[async_trait]
impl SnapshotProvider for Output {
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
        let committed = self.journal.committed.borrow().clone();
        self.origin(committed.revision);
        let records = super::configuration_records(&committed.desired).map_err(failed)?;
        let elements =
            configuration_elements(records.values(), &self.publication()).map_err(failed)?;
        let mut snapshot = im::HashMap::new();
        for element in &elements {
            let record =
                GraphChangeCodec::element_record(&ElementImage::try_from(element).map_err(failed)?)
                    .map_err(failed)?;
            snapshot.insert(record.identity().clone(), record);
        }
        OutputSnapshot::try_new(
            self.cursor(committed.revision)?,
            self.source.as_str(),
            GraphChangeCodec::schema().descriptor().clone(),
            snapshot,
        )
    }
}

#[async_trait]
impl ReplayProvider for Output {
    async fn committed_head(&self) -> Result<OutputCursor, OutputReadError> {
        self.cursor(self.journal.revision())
    }

    async fn replay_after(&self, after: &OutputCursor) -> Result<OutputReplay, OutputReadError> {
        let head = self.committed_head().await?;
        after.ensure_same_epoch(&head)?;
        let gap = || OutputReadError::Gap {
            requested: after.sequence(),
            oldest: None,
            latest: head.sequence(),
        };
        if after.sequence() > head.sequence() {
            return Err(gap());
        }
        let changes = match self.changes(after.sequence(), head.sequence()).await {
            Ok(changes) => changes,
            Err(error)
                if matches!(
                    error.downcast_ref::<ManagementError>(),
                    Some(ManagementError::ChangesNotRetained { .. })
                ) =>
            {
                return Err(gap());
            }
            Err(error) => return Err(failed(error)),
        };
        let envelopes = changes
            .iter()
            .map(|change| self.envelope(change))
            .collect::<anyhow::Result<_>>()
            .map_err(failed)?;
        OutputReplay::try_new(after.clone(), head, envelopes)
    }
}

/// A source that publishes each committed change of its instance's
/// configuration as one change set on its `out` port.
///
/// It is built by [`ConfigurationChangesSourceFactory`] for the kind
/// `drasi.source/configuration-changes`.
pub struct ConfigurationChangesSource {
    descriptor: ComponentDescriptor,
    output: Arc<Output>,
    readers: OutputReaders,
    committed: watch::Receiver<CommittedConfiguration>,
    /// The last revision published.
    published: Option<u64>,
    pending: std::collections::VecDeque<ConfigurationChange>,
}

impl ConfigurationChangesSource {
    fn new(
        journal: ConfigurationJournal,
        instance_id: &str,
        graph_id: &str,
        source: ComponentId,
        stream: StreamId,
    ) -> anyhow::Result<Self> {
        let output = Arc::new(Output {
            producer: Mutex::new(None),
            journal,
            instance_id: instance_id.to_owned(),
            graph_id: graph_id.to_owned(),
            source,
            stream,
            origin: Mutex::new(None),
        });
        let port = PortId::try_new(OUTPUT)?;
        Ok(Self {
            descriptor: descriptor(output.source.clone())?,
            committed: output.journal.committed.clone(),
            readers: OutputReaders::new()
                .with_snapshot(port.clone(), output.clone())
                .with_replay(port, output.clone()),
            output,
            published: None,
            pending: Default::default(),
        })
    }

    /// The last revision published; at first, the origin. A source object
    /// keeps it across a stop and a start, so it neither repeats nor misses
    /// a change.
    fn begin(&mut self) -> u64 {
        *self
            .published
            .get_or_insert_with(|| self.output.origin(self.output.journal.revision()))
    }
}

#[async_trait]
impl Component for ConfigurationChangesSource {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        declaration(&self.descriptor, self.output.journal.durable).claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn output_readers(&self) -> OutputReaders {
        self.readers.clone()
    }
    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()> {
        let output = &self.output;
        let assigned = context.output_incarnation(&PortId::try_new(OUTPUT)?)?;
        // A durable journal's output keeps the incarnation the graph
        // assigned at its first start beside the journal, and gets a new one
        // when the store lost the journal; any other takes the one the graph
        // assigned this object.
        let incarnation = if output.journal.durable {
            match output.journal.store.journal_incarnation().await? {
                Some(kept) => kept,
                None => output
                    .journal
                    .store
                    .keep_journal_incarnation(assigned)
                    .await
                    .map_err(|error| {
                        error.context(format!(
                            "durable output {} of configuration-changes source {} has nowhere to keep its incarnation",
                            output.stream, output.source
                        ))
                    })?,
            }
        } else {
            assigned
        };
        *output.producer.lock_recover() = Some(GraphProducerIdentity::new(
            output.instance_id.clone(),
            output.graph_id.clone(),
            output.source.clone(),
            output.stream.clone(),
            incarnation,
            output.journal.durable,
        )?);
        self.begin();
        Ok(())
    }
    crate::passive_component_lifecycle!(initialize, pause, resume, stop, dispose);
}

#[async_trait]
impl Source for ConfigurationChangesSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        loop {
            if let Some(change) = self.pending.pop_front() {
                let envelope = self.output.envelope(&change)?;
                self.published = Some(change.revision);
                return Ok(Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new(OUTPUT)?,
                    envelope,
                }));
            }
            let published = self.begin();
            let head = self.committed.borrow_and_update().revision;
            if head > published {
                let changes = self.output.changes(published, head).await?;
                anyhow::ensure!(
                    changes.first().map(|change| change.from_revision) == Some(published)
                        && changes.last().map(|change| change.revision) == Some(head),
                    "the configuration journal does not hold every change after revision {published}"
                );
                self.pending.extend(changes);
                continue;
            }
            if self.committed.changed().await.is_err() {
                // The configuration owner has closed: no change follows.
                std::future::pending::<()>().await;
            }
        }
    }
}

/// A configuration-changes source's one typed graph output, and the state
/// port its subscribers take their starting state from.
fn descriptor(id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
    let schema = GraphChangeCodec::schema().descriptor().clone();
    Ok(ComponentDescriptor::try_new(
        id,
        vec![
            PortDescriptor::new(
                PortId::try_new(OUTPUT)?,
                PortDirection::Output,
                schema.clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::bootstrap(
                PortId::try_new(drasi_contracts::BOOTSTRAP_OUTPUT_PORT)?,
                PortDirection::Output,
                schema,
                PipeRequirements::default(),
            ),
        ],
    )?)
}

/// The factory of [`ConfigurationChangesSource`] components. Its one
/// setting, `stream`, is derived; its `journal` slot is the instance's
/// journal, which DrasiLib builds for a `configurationJournal` entry.
pub struct ConfigurationChangesSourceFactory {
    descriptor: FactoryDescriptor,
}

impl Default for ConfigurationChangesSourceFactory {
    // INVARIANT: a constant implementation identity and settings are valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(CONFIGURATION_CHANGES_KIND, "1")
                    .expect("implementation"),
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("stream"),
                        ConfigurationField::described(
                            ConfigurationType::String,
                            true,
                            "The stream of the `out` port.",
                            serde_json::json!({
                                drasi_contracts::definition::DERIVED_KEYWORD:
                                    drasi_contracts::definition::DerivedSetting::Stream.as_str(),
                            }),
                        )
                        .expect("constant configuration-changes settings"),
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::from([(
                    Arc::from("journal"),
                    ResourceRequirement::exactly_one::<ConfigurationJournal>(
                        ResourcePurpose::Inspection,
                    ),
                )]),
            },
        }
    }
}

#[async_trait]
impl ComponentFactory for ConfigurationChangesSourceFactory {
    /// Durable exactly when its bound journal is ([`declaration`]).
    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        Ok(declaration(
            &request.specification.descriptor,
            request.bound_persistence("journal").unwrap_or(false),
        ))
    }
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        drasi_contracts::KindCapabilities::origin_outputs().with_provides(
            drasi_contracts::Claim::output(
                drasi_contracts::Capability::StartingState,
                PortId::output(),
            ),
        )
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn record_schemas(&self) -> Vec<Arc<crate::graph::Schema>> {
        vec![GraphChangeCodec::schema()]
    }
    fn record_namespace(
        &self,
        _specification: &ComponentSpecification,
        _port: &PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        Some(drasi_contracts::definition::RecordNamespace::ComponentId)
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration =
            crate::graph::configuration_settings(&self.descriptor.configuration, configuration)?;
        Ok(ComponentSpecification {
            descriptor: descriptor(id)?,
            role: ComponentRole::Source,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        if spec.descriptor != descriptor(spec.descriptor.id().clone())? {
            anyhow::bail!("a configuration-changes source requires its typed graph output");
        }
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("stream") {
            StreamId::try_new(
                value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid configuration-changes stream"))?,
            )?;
        }
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let journal = context
            .resources::<ConfigurationJournal>("journal")
            .map_err(ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!(
                    "missing configuration journal resource"
                ))
            })?;
        let stream = context
            .configuration()
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!(
                    "missing configuration-changes stream"
                ))
            })?;
        let stream = StreamId::try_new(stream).map_err(ComponentCreationError::terminal)?;
        let source = ConfigurationChangesSource::new(
            (*journal).clone(),
            &context.instance_id,
            &context.graph_id,
            context.component_id.clone(),
            stream,
        )
        .map_err(ComponentCreationError::terminal)?;
        Ok(ConstructedComponent::source(Box::new(source)))
    }
}

#[cfg(test)]
mod tests;
