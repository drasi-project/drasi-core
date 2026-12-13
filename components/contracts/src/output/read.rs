// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional, per-output read capabilities.
//!
//! A component registers a [`SnapshotProvider`] and/or a [`ReplayProvider`] for
//! each output port it can actually serve. The two are independent: neither
//! implies the other, and neither implies persistence. Providers derive their
//! answers from the component's own data representation; there is no shared row
//! store, and absence of a provider is explicit rather than an empty result.
//!
//! Every successful answer names the real output epoch ([`GraphProducerIdentity`])
//! and committed logical sequence it observed together, so a subscriber can detect
//! an epoch change or a retention gap instead of reading a coherent-looking but
//! different history. Combining a snapshot with a replay from its cursor detects
//! gaps; it is not by itself a gap-free live handover.

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;

use crate::{
    ChangeEnvelope, ComponentDescriptor, ComponentId, GraphProducerIdentity, GraphProducerProgress,
    PortDirection, PortId, Record, RecordId, RecordImage, SchemaDescriptor, SnapshotFollowProvider,
};

/// The output a projector's cuts belong to ([`StateProjector::cut_namespace`]):
/// its construction scope, graph, component and stream. It carries no
/// incarnation: a projected cut takes the incarnation of the cut it projects
/// ([`OutputCursor::projected_by`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputNamespace {
    construction_scope: String,
    graph_id: String,
    component_id: ComponentId,
    stream: crate::StreamId,
}

impl OutputNamespace {
    /// Returns the namespace of `component`'s output `stream`.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid scope or graph identifier.
    pub fn try_new(
        construction_scope: String,
        graph_id: String,
        component_id: ComponentId,
        stream: crate::StreamId,
    ) -> anyhow::Result<Self> {
        let namespace = Self {
            construction_scope,
            graph_id,
            component_id,
            stream,
        };
        namespace.validate()?;
        Ok(namespace)
    }

    /// Checks the identifiers.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid scope or graph identifier.
    pub fn validate(&self) -> anyhow::Result<()> {
        crate::data::validate_identifier("output construction scope", &self.construction_scope)?;
        crate::data::validate_identifier("output graph", &self.graph_id)?;
        Ok(())
    }

    /// Returns the component.
    pub fn component_id(&self) -> &ComponentId {
        &self.component_id
    }

    /// Returns the output stream.
    pub fn stream(&self) -> &crate::StreamId {
        &self.stream
    }
}

/// One output port of one component.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct OutputEndpoint {
    /// The component.
    pub component: ComponentId,
    /// The component's output port.
    pub port: PortId,
}

impl OutputEndpoint {
    /// Returns the endpoint of a component's output port.
    pub fn new(component: ComponentId, port: PortId) -> Self {
        Self { component, port }
    }
}

/// One declared incoming edge as the consuming component sees it: the input
/// port that receives the data, the producer's actual output port, and the
/// stream that output carries. The graph supplies these from its validated
/// topology; a subscriber never derives a port from a stream or chooses a
/// producer's first port.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct InputBinding {
    /// The subscriber's input port that receives the data.
    pub input_port: PortId,
    /// The producer's output port.
    pub output: OutputEndpoint,
    /// The stream the producer's output carries.
    pub stream: crate::StreamId,
}

impl std::fmt::Display for OutputEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}/{}", self.component, self.port)
    }
}

/// A read capability an output port can provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutputCapability {
    /// A coherent snapshot ([`SnapshotProvider`]).
    Snapshot,
    /// Replay of committed history ([`ReplayProvider`]).
    Replay,
    /// A snapshot followed by a live tail ([`SnapshotFollowProvider`]).
    SnapshotFollow,
}

impl std::fmt::Display for OutputCapability {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Snapshot => "snapshot",
            Self::Replay => "replay",
            Self::SnapshotFollow => "snapshot-follow",
        })
    }
}

/// An output read that could not be answered.
#[derive(Debug, thiserror::Error)]
pub enum OutputReadError {
    /// The component is not currently able to give a coherent answer.
    #[error("output is not ready: {0}")]
    NotReady(String),
    /// Committed history after `requested` is no longer (or not yet) available.
    #[error("output history after {requested} is unavailable; oldest retained {oldest:?}, latest {latest}")]
    Gap {
        /// The sequence the read asked to start after.
        requested: u64,
        /// The oldest retained sequence, if any.
        oldest: Option<u64>,
        /// The latest committed sequence.
        latest: u64,
    },
    /// The cursor belongs to another producer epoch than the current output.
    #[error("output epoch changed")]
    EpochChanged {
        /// The epoch the cursor belongs to.
        requested: Box<GraphProducerIdentity>,
        /// The output's current epoch.
        current: Box<GraphProducerIdentity>,
    },
    /// The provider's component generation or lifecycle ended, or it was replaced.
    #[error("output provider was retired")]
    Retired,
    /// The snapshot-follow lease expired.
    #[error("output follow lease expired")]
    LeaseExpired,
    /// No such declared output port exists in the current publication.
    #[error("unknown output {0}")]
    UnknownOutput(OutputEndpoint),
    /// No such component exists in the current publication.
    #[error("unknown output component {0}")]
    UnknownComponent(ComponentId),
    /// The output exists but registered no such provider.
    #[error("output {endpoint} does not provide {capability}")]
    Absent {
        /// The output.
        endpoint: OutputEndpoint,
        /// The missing capability.
        capability: OutputCapability,
    },
    /// A provider's answer violated the output-read contract.
    #[error("invalid output read: {0}")]
    Invalid(String),
    /// The provider failed.
    #[error(transparent)]
    Failed(anyhow::Error),
}

impl OutputReadError {
    /// Returns an [`Invalid`](Self::Invalid) error with a message.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

/// A committed logical position within one producer epoch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputCursor {
    producer: GraphProducerIdentity,
    sequence: u64,
}

impl OutputCursor {
    /// Returns a cursor at a committed sequence of a producer epoch.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for an invalid producer identity.
    pub fn try_new(
        producer: GraphProducerIdentity,
        sequence: u64,
    ) -> Result<Self, OutputReadError> {
        producer
            .validate()
            .map_err(|error| OutputReadError::invalid(error.to_string()))?;
        Ok(Self { producer, sequence })
    }

    /// Returns the producer identity the cursor belongs to.
    pub fn producer(&self) -> &GraphProducerIdentity {
        &self.producer
    }

    /// Returns the producer epoch (its incarnation).
    pub fn epoch(&self) -> u64 {
        self.producer.incarnation()
    }

    /// Returns the committed logical sequence.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Returns a cursor of the same epoch at another committed sequence, such as
    /// 0 for "from the start".
    pub fn at_sequence(&self, sequence: u64) -> Self {
        Self {
            producer: self.producer.clone(),
            sequence,
        }
    }

    /// Translates this cut into the output of a projector `owner` that emits
    /// one envelope per input (including empty progress): the same position
    /// in `owner`'s output, under the incarnation of the output it projects,
    /// whose numbering the projected one follows. A projected numbering
    /// begins again exactly when the projected one does, and is ordered as it
    /// is. The continuous model's transport counter is not a logical output
    /// position.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Failed`] for an invalid identity.
    pub fn projected_by(&self, owner: &OutputNamespace) -> Result<Self, OutputReadError> {
        let producer = GraphProducerIdentity::volatile(
            owner.construction_scope.clone(),
            owner.graph_id.clone(),
            owner.component_id.clone(),
            owner.stream.clone(),
            self.producer.incarnation(),
        )
        .map_err(OutputReadError::Failed)?;
        Self::try_new(producer, self.sequence)
    }

    /// Checks that `current` belongs to this cursor's producer epoch, stream
    /// and scope.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::EpochChanged`] otherwise.
    pub fn ensure_same_epoch(&self, current: &Self) -> Result<(), OutputReadError> {
        if self.producer == current.producer {
            Ok(())
        } else {
            Err(OutputReadError::EpochChanged {
                requested: Box::new(self.producer.clone()),
                current: Box::new(current.producer.clone()),
            })
        }
    }
}

/// The complete output contents at one cursor, as ordinary full-image records
/// of the output's declared schema. `dataset` scopes an empty snapshot
/// explicitly; transport size budgets are enforced by the transport, not here.
#[derive(Clone)]
pub struct OutputSnapshot {
    cursor: OutputCursor,
    dataset: String,
    schema: SchemaDescriptor,
    records: im::HashMap<RecordId, Record>,
}

impl OutputSnapshot {
    /// Returns a snapshot of full-image records keyed by their identities.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for an empty dataset scope, or a
    /// record keyed by another identity, of another schema or not a full image.
    pub fn try_new(
        cursor: OutputCursor,
        dataset: impl Into<String>,
        schema: SchemaDescriptor,
        records: im::HashMap<RecordId, Record>,
    ) -> Result<Self, OutputReadError> {
        let dataset = dataset.into();
        if dataset.is_empty() {
            return Err(OutputReadError::invalid("empty snapshot dataset scope"));
        }
        for (identity, record) in &records {
            if identity != record.identity() || record.schema() != &schema {
                return Err(OutputReadError::invalid(
                    "snapshot record is keyed by another identity or has another schema",
                ));
            }
            if record.image() != RecordImage::Full {
                return Err(OutputReadError::invalid(
                    "a complete snapshot cannot contain patch or partial records",
                ));
            }
        }
        Ok(Self {
            cursor,
            dataset,
            schema,
            records,
        })
    }

    /// Returns the cursor the snapshot was taken at.
    pub fn cursor(&self) -> &OutputCursor {
        &self.cursor
    }
    /// Returns the dataset scope.
    pub fn dataset(&self) -> &str {
        &self.dataset
    }
    /// Returns the records' schema.
    pub fn schema(&self) -> &SchemaDescriptor {
        &self.schema
    }
    /// Returns the records, by identity.
    pub fn records(&self) -> &im::HashMap<RecordId, Record> {
        &self.records
    }
}

impl std::fmt::Debug for OutputSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OutputSnapshot")
            .field("cursor", &self.cursor)
            .field("dataset", &self.dataset)
            .field("records", &self.records.len())
            .finish()
    }
}

/// Committed output after a cursor, through the provider's committed head.
/// Positions are the producer's logical sequences, not transport sequences, so
/// re-emitted history keeps its position.
#[derive(Debug, Clone)]
pub struct OutputReplay {
    after: OutputCursor,
    head: OutputCursor,
    envelopes: Vec<ChangeEnvelope>,
}

impl OutputReplay {
    /// Every envelope must carry the producer's current progress marker for
    /// exactly `head`'s producer and epoch, with logical sequences strictly
    /// increasing within `(after, head]`. The provider remains responsible for
    /// reporting a gap rather than omitting retained history.
    pub fn try_new(
        after: OutputCursor,
        head: OutputCursor,
        envelopes: Vec<ChangeEnvelope>,
    ) -> Result<Self, OutputReadError> {
        after.ensure_same_epoch(&head)?;
        if after.sequence > head.sequence {
            return Err(OutputReadError::invalid(
                "replay cursor is beyond the committed head",
            ));
        }
        let mut previous = after.sequence;
        for envelope in &envelopes {
            let progress = GraphProducerProgress::from_envelope(envelope)
                .map_err(|error| OutputReadError::invalid(error.to_string()))?
                .ok_or_else(|| {
                    OutputReadError::invalid("replayed output lacks its producer's progress marker")
                })?;
            if progress.identity() != &head.producer {
                return Err(OutputReadError::invalid(
                    "replayed output belongs to another producer or epoch",
                ));
            }
            let sequence = progress.sequence();
            if sequence <= previous || sequence > head.sequence {
                return Err(OutputReadError::invalid(
                    "replayed output is out of order or outside the committed range",
                ));
            }
            previous = sequence;
        }
        if previous != head.sequence {
            return Err(OutputReadError::invalid(
                "replay does not reach its reported committed head",
            ));
        }
        Ok(Self {
            after,
            head,
            envelopes,
        })
    }

    /// Returns the cursor the replay starts after.
    pub fn after(&self) -> &OutputCursor {
        &self.after
    }
    /// Returns the committed head the replay reaches.
    pub fn head(&self) -> &OutputCursor {
        &self.head
    }
    /// Returns the replayed envelopes, in order.
    pub fn envelopes(&self) -> &[ChangeEnvelope] {
        &self.envelopes
    }
    /// Returns the replayed envelopes, consuming the replay.
    pub fn into_envelopes(self) -> Vec<ChangeEnvelope> {
        self.envelopes
    }
}

/// Produces a coherent, scoped snapshot from the component's own state. Must
/// return a typed error when it cannot; never an empty success.
#[async_trait]
pub trait SnapshotProvider: Send + Sync {
    /// Returns the output's current coherent snapshot.
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError>;
}

/// One independent point-in-time scan. This capability never establishes a
/// live subscription, creates replication resources, or borrows a subscriber's
/// checkpoint. A coherent external view need not have a replayable output cursor.
pub type StateScan = std::pin::Pin<
    Box<dyn futures_core::Stream<Item = Result<ChangeEnvelope, OutputReadError>> + Send>,
>;

/// An effect-free read of a provider's current state, separate from its
/// bootstrap handover.
#[async_trait]
pub trait IndependentStateProvider: Send + Sync {
    /// `represented` is the data output being read. The other ports are the
    /// actual bound provider attachment, not a synthetic data subscription.
    async fn open_state(
        &self,
        represented: &OutputEndpoint,
        input_port: &PortId,
        provider_port: &PortId,
    ) -> Result<StateScan, OutputReadError>;
}

/// Read-only mapping of one input's state to one output. Implementations must
/// not call the live component, advance its progress or publish to its subscribers.
#[async_trait]
pub trait StateProjector: Send + Sync {
    /// Returns the output that namespaces projected cuts, opting in to a live
    /// handoff. Opt in only when
    /// the live instance emits exactly one envelope per input, stamping its logical
    /// position with [`OutputCursor::projected_by`], and projected images agree
    /// with applying its live changes. Otherwise the operation is a one-shot read,
    /// never an implicit handoff.
    fn cut_namespace(&self) -> Option<&OutputNamespace> {
        None
    }

    /// Projects one input batch to the output. Both batches contain ordinary
    /// full-image additions. An empty output batch filters the input; neither
    /// batch's sequence is a live cursor.
    async fn project(&self, batch: ChangeEnvelope) -> Result<ChangeEnvelope, OutputReadError>;
}

/// Checks a state page before importing it or passing it to a read-only
/// projector.
///
/// # Errors
///
/// Returns [`OutputReadError::Invalid`] unless the batch has no control and
/// holds only full-image additions in `schema`.
pub fn validate_state_batch(
    batch: &ChangeEnvelope,
    schema: &SchemaDescriptor,
) -> Result<(), OutputReadError> {
    if batch.system().control().is_some()
        || batch.changes().schema() != schema
        || !batch.changes().operations().iter().all(|op| {
            matches!(op, crate::ChangeOperation::Added { after, .. }
                if after.image() == RecordImage::Full && after.schema() == schema)
        })
    {
        return Err(OutputReadError::invalid(
            "current state must contain full additions in the declared schema",
        ));
    }
    Ok(())
}

/// Replays committed output envelopes from retained history. Independent of
/// [`SnapshotProvider`]; retention and persistence are the provider's own.
#[async_trait]
pub trait ReplayProvider: Send + Sync {
    /// Returns the current committed head, usable as `after` for a first
    /// replay.
    async fn committed_head(&self) -> Result<OutputCursor, OutputReadError>;

    /// Returns the committed output after `after`.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::EpochChanged`] or [`OutputReadError::Gap`]
    /// when that history cannot be supplied.
    async fn replay_after(&self, after: &OutputCursor) -> Result<OutputReplay, OutputReadError>;
}

/// Providers registered for one output port.
#[derive(Clone, Default)]
pub struct OutputPortReaders {
    independent: Option<Arc<dyn IndependentStateProvider>>,
    provider_input: Option<PortId>,
    projection: Option<(PortId, Arc<dyn StateProjector>)>,
    snapshot: Option<Arc<dyn SnapshotProvider>>,
    replay: Option<Arc<dyn ReplayProvider>>,
    snapshot_follow: Option<Arc<dyn SnapshotFollowProvider>>,
    query: Option<Arc<dyn crate::QueryViewProvider>>,
}

impl OutputPortReaders {
    /// Returns the projected input and its projector, if registered.
    pub fn projection(&self) -> Option<(&PortId, &Arc<dyn StateProjector>)> {
        self.projection.as_ref().map(|(input, op)| (input, op))
    }

    /// Returns the snapshot provider, if registered.
    pub fn snapshot(&self) -> Option<&Arc<dyn SnapshotProvider>> {
        self.snapshot.as_ref()
    }
    /// Returns the replay provider, if registered.
    pub fn replay(&self) -> Option<&Arc<dyn ReplayProvider>> {
        self.replay.as_ref()
    }
    /// Returns the snapshot-follow provider, if registered.
    pub fn snapshot_follow(&self) -> Option<&Arc<dyn SnapshotFollowProvider>> {
        self.snapshot_follow.as_ref()
    }
    /// Returns the query view provider, if registered.
    pub fn query(&self) -> Option<&Arc<dyn crate::QueryViewProvider>> {
        self.query.as_ref()
    }
}

/// A component's registered providers, keyed by output port. Capability is
/// exactly the set of registered providers; there are no separate flags.
#[derive(Clone, Default)]
pub struct OutputReaders {
    ports: BTreeMap<PortId, OutputPortReaders>,
}

impl OutputReaders {
    /// Returns an empty registration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a snapshot provider for an output port.
    pub fn with_snapshot(mut self, port: PortId, provider: Arc<dyn SnapshotProvider>) -> Self {
        self.ports.entry(port).or_default().snapshot = Some(provider);
        self
    }

    /// Registers a provider node's effect-free read separately from its
    /// potentially stateful handover protocol.
    pub fn with_independent_provider(
        mut self,
        port: PortId,
        provider: Arc<dyn IndependentStateProvider>,
    ) -> Self {
        self.ports.entry(port).or_default().independent = Some(provider);
        self
    }

    /// Declares that this output represents the external data supplied by the
    /// named input.
    ///
    /// A startup seed on a query or reaction is not implicitly its output.
    pub fn with_provider_input(mut self, output: PortId, input: PortId) -> Self {
        self.ports.entry(output).or_default().provider_input = Some(input);
        self
    }

    /// Registers a projection of an input's state to an output port.
    pub fn with_projection(
        mut self,
        output: PortId,
        input: PortId,
        projector: Arc<dyn StateProjector>,
    ) -> Self {
        self.ports.entry(output).or_default().projection = Some((input, projector));
        self
    }

    /// Registers a replay provider for an output port.
    pub fn with_replay(mut self, port: PortId, provider: Arc<dyn ReplayProvider>) -> Self {
        self.ports.entry(port).or_default().replay = Some(provider);
        self
    }

    /// Registers a snapshot-follow provider for an output port.
    pub fn with_snapshot_follow(
        mut self,
        port: PortId,
        provider: Arc<dyn SnapshotFollowProvider>,
    ) -> Self {
        self.ports.entry(port).or_default().snapshot_follow = Some(provider);
        self
    }

    /// Registers a query view provider for an output port.
    pub fn with_query(mut self, port: PortId, provider: Arc<dyn crate::QueryViewProvider>) -> Self {
        self.ports.entry(port).or_default().query = Some(provider);
        self
    }

    /// Returns the registrations, by output port.
    pub fn ports(&self) -> &BTreeMap<PortId, OutputPortReaders> {
        &self.ports
    }

    /// Returns whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.ports.is_empty()
    }

    /// Checks every registration against the component's declared ports.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for a registration on an undeclared
    /// output port or of the wrong port kind.
    pub fn validate(&self, descriptor: &ComponentDescriptor) -> Result<(), OutputReadError> {
        for (port, readers) in &self.ports {
            let declared = descriptor.ports().iter().find(|declared| {
                declared.id() == port && declared.direction() == PortDirection::Output
            });
            let Some(declared) = declared else {
                return Err(OutputReadError::invalid(format!(
                    "{} registers output readers for undeclared output port {port}",
                    descriptor.id()
                )));
            };
            if readers.independent.is_some() && declared.kind() != crate::PortKind::Bootstrap {
                return Err(OutputReadError::invalid(format!(
                    "independent provider {port} is not a bootstrap output"
                )));
            }
            if let Some((input, _)) = &readers.projection {
                if declared.kind() != crate::PortKind::Data
                    || readers.snapshot.is_some()
                    || readers.provider_input.is_some()
                    || !descriptor.ports().iter().any(|p| {
                        p.id() == input
                            && p.direction() == PortDirection::Input
                            && p.kind() == crate::PortKind::Data
                    })
                {
                    return Err(OutputReadError::invalid(format!(
                        "invalid state projection from {input} to {port}"
                    )));
                }
            }
            if let Some(input) = &readers.provider_input {
                if declared.kind() != crate::PortKind::Data
                    || !descriptor.ports().iter().any(|p| {
                        p.id() == input
                            && p.direction() == PortDirection::Input
                            && p.kind() == crate::PortKind::Bootstrap
                            && p.schema() == declared.schema()
                    })
                {
                    return Err(OutputReadError::invalid(format!(
                        "invalid provider input {input} for data output {port}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Returns a non-owning copy for registry publication.
    pub fn downgrade(&self) -> WeakOutputReaders {
        WeakOutputReaders {
            ports: self
                .ports
                .iter()
                .map(|(port, readers)| {
                    (
                        port.clone(),
                        WeakOutputPortReaders {
                            independent: readers.independent.as_ref().map(Arc::downgrade),
                            provider_input: readers.provider_input.clone(),
                            projection: readers
                                .projection
                                .as_ref()
                                .map(|(input, op)| (input.clone(), Arc::downgrade(op))),
                            snapshot: readers.snapshot.as_ref().map(Arc::downgrade),
                            replay: readers.replay.as_ref().map(Arc::downgrade),
                            snapshot_follow: readers.snapshot_follow.as_ref().map(Arc::downgrade),
                            query: readers.query.as_ref().map(Arc::downgrade),
                        },
                    )
                })
                .collect(),
        }
    }
}

/// Non-owning references to the providers registered for one output port.
#[derive(Clone)]
pub struct WeakOutputPortReaders {
    independent: Option<std::sync::Weak<dyn IndependentStateProvider>>,
    provider_input: Option<PortId>,
    projection: Option<(PortId, std::sync::Weak<dyn StateProjector>)>,
    snapshot: Option<std::sync::Weak<dyn SnapshotProvider>>,
    replay: Option<std::sync::Weak<dyn ReplayProvider>>,
    snapshot_follow: Option<std::sync::Weak<dyn SnapshotFollowProvider>>,
    query: Option<std::sync::Weak<dyn crate::QueryViewProvider>>,
}

impl WeakOutputPortReaders {
    /// Returns the projected input and its projector, if registered.
    pub fn projection(&self) -> Option<(&PortId, &std::sync::Weak<dyn StateProjector>)> {
        self.projection.as_ref().map(|(input, op)| (input, op))
    }

    /// Returns the independent state provider, if registered.
    pub fn independent_provider(&self) -> Option<&std::sync::Weak<dyn IndependentStateProvider>> {
        self.independent.as_ref()
    }
    /// Returns the input whose provider data this output represents, if
    /// registered.
    pub fn provider_input(&self) -> Option<&PortId> {
        self.provider_input.as_ref()
    }
    /// Returns whether a snapshot provider is registered.
    pub fn snapshot_is_provided(&self) -> bool {
        self.snapshot.is_some()
    }
    /// Returns whether a replay provider is registered.
    pub fn replay_is_provided(&self) -> bool {
        self.replay.is_some()
    }
    /// Returns whether a snapshot-follow provider is registered.
    pub fn snapshot_follow_is_provided(&self) -> bool {
        self.snapshot_follow.is_some()
    }

    /// Returns the snapshot-follow provider, if registered.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Retired`] when the provider was dropped.
    pub fn upgrade_snapshot_follow(
        &self,
    ) -> Result<Option<Arc<dyn SnapshotFollowProvider>>, OutputReadError> {
        self.snapshot_follow
            .as_ref()
            .map(|provider| provider.upgrade().ok_or(OutputReadError::Retired))
            .transpose()
    }

    /// Returns the snapshot provider, if registered.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Retired`] when the provider was dropped.
    pub fn upgrade_snapshot(&self) -> Result<Option<Arc<dyn SnapshotProvider>>, OutputReadError> {
        self.snapshot
            .as_ref()
            .map(|provider| provider.upgrade().ok_or(OutputReadError::Retired))
            .transpose()
    }

    /// Returns the query view provider, if registered.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Retired`] when the provider was dropped.
    pub fn upgrade_query(
        &self,
    ) -> Result<Option<Arc<dyn crate::QueryViewProvider>>, OutputReadError> {
        self.query
            .as_ref()
            .map(|provider| provider.upgrade().ok_or(OutputReadError::Retired))
            .transpose()
    }

    /// Returns the replay provider, if registered.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Retired`] when the provider was dropped.
    pub fn upgrade_replay(&self) -> Result<Option<Arc<dyn ReplayProvider>>, OutputReadError> {
        self.replay
            .as_ref()
            .map(|provider| provider.upgrade().ok_or(OutputReadError::Retired))
            .transpose()
    }

    /// Returns whether both publications name the same registered provider
    /// objects.
    pub fn same_providers(&self, other: &Self) -> bool {
        fn same<T: ?Sized>(
            left: &Option<std::sync::Weak<T>>,
            right: &Option<std::sync::Weak<T>>,
        ) -> bool {
            match (left, right) {
                (None, None) => true,
                (Some(left), Some(right)) => {
                    left.as_ptr() as *const () == right.as_ptr() as *const ()
                }
                _ => false,
            }
        }
        let same_projection = match (&self.projection, &other.projection) {
            (None, None) => true,
            (Some((a, left)), Some((b, right))) => a == b && left.ptr_eq(right),
            _ => false,
        };
        same_projection
            && self.provider_input == other.provider_input
            && same(&self.independent, &other.independent)
            && same(&self.snapshot, &other.snapshot)
            && same(&self.replay, &other.replay)
            && same(&self.snapshot_follow, &other.snapshot_follow)
            && same(&self.query, &other.query)
    }
}

/// Weak publication of [`OutputReaders`], so a graph registry never keeps a
/// retired component's provider alive.
#[derive(Clone, Default)]
pub struct WeakOutputReaders {
    ports: BTreeMap<PortId, WeakOutputPortReaders>,
}

impl WeakOutputReaders {
    /// Returns the registrations of an output port.
    pub fn port(&self, port: &PortId) -> Option<&WeakOutputPortReaders> {
        self.ports.get(port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamId;

    fn producer(epoch: u64) -> GraphProducerIdentity {
        GraphProducerIdentity::new(
            "scope".into(),
            "graph".into(),
            ComponentId::try_new("cb8af9d6-584e-5f22-aaec-5f4c14d3e5af").unwrap(),
            StreamId::try_new("component/out").unwrap(),
            epoch,
            true,
        )
        .unwrap()
    }

    #[test]
    fn cursors_of_different_epochs_are_never_comparable() {
        let first = OutputCursor::try_new(producer(1), 4).unwrap();
        let second = OutputCursor::try_new(producer(2), 4).unwrap();
        assert!(first.ensure_same_epoch(&first.at_sequence(0)).is_ok());
        assert!(matches!(
            first.ensure_same_epoch(&second),
            Err(OutputReadError::EpochChanged { .. })
        ));
        assert!(matches!(
            OutputReplay::try_new(first, second, Vec::new()),
            Err(OutputReadError::EpochChanged { .. })
        ));
    }

    #[test]
    fn replay_rejects_a_cursor_beyond_its_head() {
        let ahead = OutputCursor::try_new(producer(1), 5).unwrap();
        let head = ahead.at_sequence(4);
        assert!(matches!(
            OutputReplay::try_new(ahead, head, Vec::new()),
            Err(OutputReadError::Invalid(_))
        ));
    }

    #[test]
    fn replay_cannot_report_a_newer_head_without_returning_its_history() {
        let after = OutputCursor::try_new(producer(1), 0).unwrap();
        let head = after.at_sequence(1);
        assert!(matches!(
            OutputReplay::try_new(after.clone(), head, Vec::new()),
            Err(OutputReadError::Invalid(_))
        ));
        assert!(OutputReplay::try_new(after.clone(), after, Vec::new()).is_ok());
    }

    #[test]
    fn readers_must_name_declared_output_ports() {
        struct Never;
        #[async_trait]
        impl SnapshotProvider for Never {
            async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
                Err(OutputReadError::NotReady("test".into()))
            }
        }
        let descriptor = ComponentDescriptor::try_new(
            ComponentId::try_new("cb8af9d6-584e-5f22-aaec-5f4c14d3e5af").unwrap(),
            vec![],
        )
        .unwrap();
        let readers =
            OutputReaders::new().with_snapshot(PortId::try_new("out").unwrap(), Arc::new(Never));
        assert!(readers.validate(&descriptor).is_err());
        assert!(OutputReaders::new().validate(&descriptor).is_ok());
    }

    #[test]
    fn weak_publication_does_not_retain_the_provider() {
        struct Never;
        #[async_trait]
        impl SnapshotProvider for Never {
            async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
                Err(OutputReadError::NotReady("test".into()))
            }
        }
        let port = PortId::try_new("out").unwrap();
        let provider: Arc<dyn SnapshotProvider> = Arc::new(Never);
        let readers = OutputReaders::new().with_snapshot(port.clone(), provider.clone());
        let weak = readers.downgrade();
        let published = weak.port(&port).unwrap();
        assert!(published.snapshot_is_provided() && !published.replay_is_provided());
        assert!(published.upgrade_snapshot().unwrap().is_some());
        drop(readers);
        drop(provider);
        assert!(matches!(
            published.upgrade_snapshot(),
            Err(OutputReadError::Retired)
        ));
    }

    struct Permissive;

    impl crate::RecordValidator for Permissive {
        fn validate_identity(
            &self,
            _: &SchemaDescriptor,
            _: &RecordId,
        ) -> std::result::Result<(), crate::RecordValidationError> {
            Ok(())
        }

        fn validate(
            &self,
            _: &SchemaDescriptor,
            _: &RecordId,
            _: RecordImage,
            _: &[u8],
        ) -> std::result::Result<(), crate::RecordValidationError> {
            Ok(())
        }
    }

    fn snapshot_with(image: RecordImage, dataset: &str) -> Result<OutputSnapshot, OutputReadError> {
        let schema = crate::Schema::new(
            SchemaDescriptor::try_new(
                crate::SchemaId::try_new("test.records").unwrap(),
                crate::SchemaVersion::try_new(1).unwrap(),
                "none",
                bytes::Bytes::from_static(b"records"),
            )
            .unwrap(),
            Arc::new(Permissive),
        );
        let identity = RecordId::try_new("ns", bytes::Bytes::from_static(b"a")).unwrap();
        let record = Record::try_new(
            &schema,
            identity.clone(),
            image,
            bytes::Bytes::from_static(b"payload"),
        )
        .unwrap();
        OutputSnapshot::try_new(
            OutputCursor::try_new(producer(1), 1).unwrap(),
            dataset,
            schema.descriptor().clone(),
            im::HashMap::unit(identity, record),
        )
    }

    #[test]
    fn a_complete_snapshot_accepts_only_full_images_and_a_nonempty_scope() {
        assert!(snapshot_with(RecordImage::Full, "dataset").is_ok());
        for image in [RecordImage::Patch, RecordImage::Partial] {
            assert!(matches!(
                snapshot_with(image, "dataset"),
                Err(OutputReadError::Invalid(_))
            ));
        }
        assert!(matches!(
            snapshot_with(RecordImage::Full, ""),
            Err(OutputReadError::Invalid(_))
        ));
        // Transport budgets, not this contract, bound the scope's length.
        assert!(snapshot_with(RecordImage::Full, &"d".repeat(4096)).is_ok());
    }

    fn envelope(
        identity: Option<&GraphProducerIdentity>,
        logical: u64,
        transport: u64,
    ) -> ChangeEnvelope {
        use drasi_core_types::models::{
            Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        };
        let stream = producer(1).stream().clone();
        let mut envelope = crate::GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("s", "a"),
                        labels: Arc::from(Vec::<Arc<str>>::new()),
                        effective_from: 1,
                    },
                    properties: ElementPropertyMap::from(serde_json::json!({})),
                },
            },
            stream,
            transport,
            None,
        )
        .unwrap();
        if let Some(identity) = identity {
            GraphProducerProgress::annotate(&mut envelope, identity, logical).unwrap();
        }
        envelope
    }

    #[test]
    fn replay_uses_the_logical_progress_marker_and_survives_reemission() {
        let after = OutputCursor::try_new(producer(1), 1).unwrap();
        let head = after.at_sequence(3);
        let identity = producer(1);
        let second = envelope(Some(&identity), 2, 2);
        let third = envelope(Some(&identity), 3, 3);
        assert!(OutputReplay::try_new(
            after.clone(),
            head.clone(),
            vec![second.clone(), third.clone()]
        )
        .is_ok());
        // Transport sequences are unrelated to the committed cursor.
        let reemitted = vec![second.reemit(900).unwrap(), third.reemit(1).unwrap()];
        assert_eq!(reemitted[0].system().sequence(), 900);
        let replay = OutputReplay::try_new(after.clone(), head.clone(), reemitted).unwrap();
        assert_eq!(replay.envelopes().len(), 2);

        // Logical order and range are enforced irrespective of transport order.
        assert!(matches!(
            OutputReplay::try_new(
                after.clone(),
                head.clone(),
                vec![third.clone(), second.clone()]
            ),
            Err(OutputReadError::Invalid(_))
        ));
        assert!(matches!(
            OutputReplay::try_new(after.clone(), after.clone(), vec![second.clone()]),
            Err(OutputReadError::Invalid(_))
        ));
        let stale = envelope(Some(&identity), 1, 50);
        assert!(matches!(
            OutputReplay::try_new(after.clone(), head.clone(), vec![stale]),
            Err(OutputReadError::Invalid(_))
        ));
    }

    #[test]
    fn replay_rejects_missing_or_foreign_producer_markers() {
        let after = OutputCursor::try_new(producer(1), 0).unwrap();
        let head = after.at_sequence(2);
        for forged in [envelope(None, 1, 1), envelope(Some(&producer(2)), 1, 1)] {
            assert!(
                matches!(
                    OutputReplay::try_new(after.clone(), head.clone(), vec![forged]),
                    Err(OutputReadError::Invalid(_))
                ),
                "an envelope not owned by the head's epoch must be rejected"
            );
        }
    }
}
