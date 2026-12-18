// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Addressed bootstrap sessions between graph components.
//!
//! A subscriber asks one producer for a snapshot with a [`BootstrapRequest`]
//! sent upstream over the control plane. The producer answers on the bootstrap
//! edge to that subscriber only: a `bootstrap/begin` marker, the snapshot records
//! tagged `bootstrap/record`, then the provider's handover or the output
//! subscriber's committed cut. On an output replay request the reply carries the
//! original retained envelopes and their head, or a typed recovery failure.
//! On a catch-up request ([`SourceCatchUp`]) a returning subscriber asks a
//! source's paired provider for the source's changes after its saved
//! position; they arrive as replay records, never as a snapshot, and the
//! session completes with the source watermark they reach or a typed
//! [`CatchUpFailure`].
//! Every frame names its session so abandoned replies cannot satisfy a new read.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::{
    emission_id, BootstrapWatermark, ChangeEnvelope, ChangeSet, ChangeSetId, ComponentId,
    ControlMessage, GraphProducerIdentity, OutputCursor, OutputReadError, PortId, SchemaDescriptor,
    StreamId, SystemMetadata, MAX_BOOTSTRAP_STATE_BYTES, MAX_CONTROL_PAYLOAD_BYTES,
};

/// Control kind of the marker that begins a session reply.
pub const BOOTSTRAP_BEGIN: &str = "bootstrap/begin";
/// Control kind of a snapshot record within a session reply.
pub const BOOTSTRAP_RECORD: &str = "bootstrap/record";
/// Control kind of provider state the subscriber must retain.
pub const BOOTSTRAP_STATE: &str = "bootstrap/state";
const OUTPUT_REPLAY: &str = "bootstrap/output-replay";
const OUTPUT_COMPLETE: &str = "bootstrap/output-complete";
const REPLAY_FAILED: &str = "bootstrap/replay-failed";
const CATCH_UP_FAILED: &str = "bootstrap/catch-up-failed";

/// The conventional bootstrap input port of a source or bootstrapping
/// continuous model: where its upstream provider (or a source relay) connects.
pub const BOOTSTRAP_INPUT_PORT: &str = "bootstrap";

/// The conventional bootstrap output port of a source, query or provider.
pub const BOOTSTRAP_OUTPUT_PORT: &str = "snapshot";
/// Control kind of a session's successful completion.
pub const BOOTSTRAP_COMPLETE: &str = "bootstrap/complete";
/// Control kind of a session's failure.
pub const BOOTSTRAP_FAILED: &str = "bootstrap/failed";

/// Maximum handover watermarks reported by one session.
pub const MAX_BOOTSTRAP_SESSION_WATERMARKS: usize = 256;

/// Maximum UTF-8 length of a session failure reason.
pub const MAX_BOOTSTRAP_FAILURE_REASON_BYTES: usize = MAX_CONTROL_PAYLOAD_BYTES;

/// Maximum encoded completion payload: the state, every watermark with its
/// position and producer identity, and framing. [`BootstrapMarker::validate`]
/// refuses a completion whose encoding exceeds it, so the sender fails instead
/// of its subscriber.
pub const MAX_BOOTSTRAP_COMPLETION_BYTES: usize = MAX_BOOTSTRAP_STATE_BYTES
    + MAX_BOOTSTRAP_SESSION_WATERMARKS * (crate::MAX_SOURCE_POSITION_BYTES / 16 + 4096);

/// Identity of one bootstrap request and its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BootstrapSessionId(uuid::Uuid);

impl BootstrapSessionId {
    /// Returns a new random session identity.
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }

    /// Returns the session identity of a UUID.
    pub const fn from_uuid(value: uuid::Uuid) -> Self {
        Self(value)
    }

    /// Returns the session identity's UUID.
    pub const fn as_uuid(&self) -> &uuid::Uuid {
        &self.0
    }
}

impl Default for BootstrapSessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for BootstrapSessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// An upstream request for one snapshot, addressed to an immediate producer.
///
/// `subscriber`/`input_port` select the bootstrap edge the reply travels on;
/// `output_port` names the producer's bootstrap output. `state` is the
/// completion state this producer returned to the subscriber by an earlier
/// completed session, if any. `persistent` reports whether the subscriber
/// retains its bootstrap outcome durably, so the producer can choose a
/// resumable (persistent) or a volatile handover. `origin` is the component
/// whose bootstrap the request serves when an intermediate component, such as
/// a source relaying to its provider, forwards it; `None` means `subscriber`.
///
/// A `resume` request comes from a persistent subscriber that already completed
/// its bootstrap and is restarting: the producer restores what its saved
/// `state` describes, such as a paired source's live handover, and completes
/// without records. It never produces a snapshot.
///
/// `labels` are the labels the origin declares it reads (a query's node and
/// relation labels). A relay forwards its origin's labels unchanged. `None`
/// means the origin does not restrict the snapshot (for example a continuous
/// model that maps labels); providers then select every configured element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapRequest {
    /// The session the request opens.
    pub session: BootstrapSessionId,
    /// The subscriber the reply travels to.
    pub subscriber: ComponentId,
    /// The subscriber's bootstrap input port.
    pub input_port: PortId,
    /// The producer's bootstrap output port.
    pub output_port: PortId,
    /// Whether the subscriber retains its bootstrap outcome durably.
    #[serde(default)]
    pub persistent: bool,
    /// The completion state this producer returned to the subscriber earlier, if
    /// any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Bytes>,
    /// The component whose bootstrap the request serves; `None` means
    /// `subscriber`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ComponentId>,
    /// Whether a persistent subscriber that already completed its bootstrap is
    /// restarting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume: bool,
    /// The subscriber's committed logical cursor; the producer replays retained
    /// output strictly after it. Distinct from restoring an opaque
    /// provider/connector handover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_after: Option<Box<OutputCursor>>,
    /// The labels the origin reads; `None` does not restrict the snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<BootstrapLabels>,
    /// A returning persistent subscriber's catch-up request: every change of
    /// `source` after the subscriber's saved checkpoint, from the source's
    /// own history. `state` may carry the saved provider handover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up_after: Option<Box<SourceCatchUp>>,
}

/// The position after which a returning subscriber catches up with a source.
///
/// A provider that answers it replays the source's changes after the
/// checkpoint as `bootstrap/output-replay` records, in the source's ordering,
/// and completes with the source watermark it read up to (the handover). It
/// never sends a snapshot. A provider that cannot answer fails the session
/// with [`CatchUpFailure::Unsupported`]; one whose history no longer reaches
/// the checkpoint fails with [`CatchUpFailure::PositionUnavailable`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceCatchUp {
    /// The source to catch up with.
    pub source: ComponentId,
    /// The subscriber's saved logical sequence for `source`.
    pub sequence: u64,
    /// The subscriber's saved source position, in the source's own format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Bytes>,
}

impl SourceCatchUp {
    /// Returns a catch-up request after a subscriber's saved checkpoint.
    pub fn new(
        source: ComponentId,
        checkpoint: &drasi_core_types::interface::SourceCheckpoint,
    ) -> Self {
        Self {
            source,
            sequence: checkpoint.sequence,
            position: checkpoint.source_position.clone(),
        }
    }

    /// Returns the saved checkpoint this request catches up after.
    pub fn checkpoint(&self) -> drasi_core_types::interface::SourceCheckpoint {
        drasi_core_types::interface::SourceCheckpoint::new(self.sequence, self.position.clone())
    }

    /// Checks the request's bounds.
    ///
    /// # Errors
    ///
    /// Returns an error for a position longer than
    /// [`MAX_SOURCE_POSITION_BYTES`](crate::MAX_SOURCE_POSITION_BYTES).
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.position
                .as_ref()
                .is_none_or(|position| position.len() <= crate::MAX_SOURCE_POSITION_BYTES),
            "catch-up position exceeds {} bytes",
            crate::MAX_SOURCE_POSITION_BYTES
        );
        Ok(())
    }
}

/// Why a catch-up session failed. Only these are typed: every other failure
/// of a catch-up session is an ordinary bootstrap failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
pub enum CatchUpFailure {
    /// The provider does not answer catch-up requests. The subscriber resumes
    /// as before and relies on its producer re-reading its live stream.
    #[error("the bootstrap provider does not answer catch-up requests")]
    Unsupported,
    /// The source no longer retains the changes after the subscriber's
    /// position. Only that subscriber resets or fails, as its recovery
    /// policy says.
    #[error("the source no longer retains the changes after the subscriber's position")]
    PositionUnavailable,
}

impl BootstrapRequest {
    /// Checks that the request's options are consistent and within bounds.
    ///
    /// # Errors
    ///
    /// Returns an error for a resume without persistent state, a catch-up or
    /// output replay combined with options it excludes, invalid labels, or state
    /// outside 1..=[`MAX_BOOTSTRAP_STATE_BYTES`] bytes.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.resume || (self.persistent && self.state.is_some()),
            "a resumed bootstrap session requires a persistent subscriber and its saved state"
        );
        if let Some(after) = &self.catch_up_after {
            after.validate()?;
            anyhow::ensure!(
                self.persistent && !self.resume && self.replay_after.is_none(),
                "a catch-up request requires a persistent subscriber and excludes resume and \
                 output replay"
            );
        }
        if let Some(after) = &self.replay_after {
            after.producer().validate()?;
            anyhow::ensure!(
                self.persistent
                    && after.producer().persistent()
                    && !self.resume
                    && self.state.is_none(),
                "output replay requires a persistent cursor, not a provider handover"
            );
        }
        if let Some(labels) = &self.labels {
            labels.validate()?;
        }
        validate_state(self.state.as_ref())
    }

    /// Returns the component whose bootstrap this request ultimately serves.
    pub fn origin(&self) -> &ComponentId {
        self.origin.as_ref().unwrap_or(&self.subscriber)
    }
}

/// Maximum number of labels of each kind a bootstrap request may carry.
pub const MAX_BOOTSTRAP_LABELS: usize = 4096;

/// Maximum UTF-8 length of one requested label.
pub const MAX_BOOTSTRAP_LABEL_BYTES: usize = 1024;

/// The element labels a bootstrapping component declares it reads.
///
/// A provider selects only the tables, endpoints or collections that produce
/// one of these labels. Its own configured selection is an upper bound: it
/// never reads more than it is configured for, and a requested label outside
/// that selection yields no data. Empty sets are a real restriction (the
/// origin reads no labels of that kind), not "everything".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapLabels {
    /// The node labels.
    #[serde(default)]
    pub nodes: std::collections::BTreeSet<String>,
    /// The relation labels.
    #[serde(default)]
    pub relations: std::collections::BTreeSet<String>,
}

impl BootstrapLabels {
    /// Returns validated labels.
    ///
    /// # Errors
    ///
    /// Returns an error as [`BootstrapLabels::validate`] does.
    pub fn new(
        nodes: impl IntoIterator<Item = impl Into<String>>,
        relations: impl IntoIterator<Item = impl Into<String>>,
    ) -> anyhow::Result<Self> {
        let labels = Self {
            nodes: nodes.into_iter().map(Into::into).collect(),
            relations: relations.into_iter().map(Into::into).collect(),
        };
        labels.validate()?;
        Ok(labels)
    }

    /// Checks the label counts and lengths.
    ///
    /// # Errors
    ///
    /// Returns an error for more than [`MAX_BOOTSTRAP_LABELS`] labels of one kind
    /// or a label outside 1..=[`MAX_BOOTSTRAP_LABEL_BYTES`] bytes.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.nodes.len() <= MAX_BOOTSTRAP_LABELS
                && self.relations.len() <= MAX_BOOTSTRAP_LABELS,
            "bootstrap request exceeds {MAX_BOOTSTRAP_LABELS} labels of one kind"
        );
        for label in self.nodes.iter().chain(&self.relations) {
            anyhow::ensure!(
                !label.is_empty() && label.len() <= MAX_BOOTSTRAP_LABEL_BYTES,
                "bootstrap labels must contain 1..={MAX_BOOTSTRAP_LABEL_BYTES} bytes"
            );
        }
        Ok(())
    }

    /// Returns whether an element with `label` is requested, as a node or relation.
    pub fn requests(&self, label: &str) -> bool {
        self.nodes.contains(label) || self.relations.contains(label)
    }

    /// Returns whether a node label is requested.
    pub fn requests_node(&self, label: &str) -> bool {
        self.nodes.contains(label)
    }

    /// Returns whether a relation label is requested.
    pub fn requests_relation(&self, label: &str) -> bool {
        self.relations.contains(label)
    }
}

/// Returns whether `labels` (the origin's request, `None` = unrestricted) selects an
/// element carrying `label`.
pub fn labels_select(labels: Option<&BootstrapLabels>, label: &str) -> bool {
    labels.is_none_or(|labels| labels.requests(label))
}

fn validate_state(state: Option<&Bytes>) -> anyhow::Result<()> {
    state.map_or(Ok(()), |state| super::validate_bootstrap_state(state))
}

/// One event of a bootstrap session reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootstrapSessionEvent {
    /// The reply begins.
    Begin,
    /// A snapshot record.
    Record,
    /// An original retained envelope; restore its event-local control on receipt.
    Replay {
        /// The envelope's original event-local control.
        control: Option<ControlMessage>,
    },
    /// The cut of an output snapshot, or the verified head of a replay.
    OutputComplete(OutputCursor),
    /// An output replay failed with a typed recovery failure.
    ReplayFailed(BootstrapReplayError),
    /// Provider state the subscriber must retain durably before it continues,
    /// such as a handover a restarted session resumes or releases. The
    /// subscriber returns the latest state with its next request.
    State {
        /// The provider state.
        state: Bytes,
    },
    /// The session completed.
    Complete {
        /// The source watermarks the snapshot reached.
        watermarks: Vec<BootstrapWatermark>,
        /// The completion state the subscriber returns with its next request.
        state: Option<Bytes>,
    },
    /// The session failed.
    Failed {
        /// Why it failed.
        reason: String,
        /// The failure's kind, when the error that ended the session had
        /// one: the subscriber's failure keeps it, so a refused connection
        /// stays retryable and a configuration error terminal.
        kind: Option<crate::FailureKind>,
    },
    /// A typed catch-up failure; see [`CatchUpFailure`].
    CatchUpFailed(CatchUpFailure),
}

/// Only loss of history or a different epoch can authorize a recovery reset.
/// Transport, provider and malformed-reply errors remain ordinary failures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BootstrapReplayError {
    /// The retained history no longer reaches the requested cursor.
    Gap {
        /// The sequence the replay asked to start after.
        requested: u64,
        /// The oldest retained sequence, if any.
        oldest: Option<u64>,
        /// The latest committed sequence.
        latest: u64,
    },
    /// The producer's epoch changed since the cursor.
    EpochChanged {
        /// The epoch the cursor belongs to.
        requested: Box<GraphProducerIdentity>,
        /// The producer's current epoch.
        current: Box<GraphProducerIdentity>,
    },
}

impl BootstrapReplayError {
    /// Returns the typed replay failure an output read error means for a replay
    /// after `after`, or `None` for an ordinary failure.
    pub fn from_read(error: &OutputReadError, after: &OutputCursor) -> Option<Self> {
        match error {
            OutputReadError::Gap {
                requested,
                oldest,
                latest,
            } if *requested == after.sequence() => Some(Self::Gap {
                requested: *requested,
                oldest: *oldest,
                latest: *latest,
            }),
            OutputReadError::EpochChanged { requested, current }
                if requested.as_ref() == after.producer()
                    && current.component_id() == requested.component_id()
                    && current != requested =>
            {
                Some(Self::EpochChanged {
                    requested: requested.clone(),
                    current: current.clone(),
                })
            }
            _ => None,
        }
    }
}

impl From<BootstrapReplayError> for OutputReadError {
    fn from(error: BootstrapReplayError) -> Self {
        match error {
            BootstrapReplayError::Gap {
                requested,
                oldest,
                latest,
            } => Self::Gap {
                requested,
                oldest,
                latest,
            },
            BootstrapReplayError::EpochChanged { requested, current } => {
                Self::EpochChanged { requested, current }
            }
        }
    }
}

/// A session event as attached to an envelope's event-local control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapMarker {
    /// The session.
    pub session: BootstrapSessionId,
    /// The session event.
    pub event: BootstrapSessionEvent,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Completion {
    session: BootstrapSessionId,
    watermarks: Vec<BootstrapWatermark>,
    state: Option<Bytes>,
}

/// The encoding of a [`Completion`], borrowed from its event.
#[derive(Serialize)]
struct CompletionView<'a> {
    session: BootstrapSessionId,
    watermarks: &'a [BootstrapWatermark],
    state: Option<&'a Bytes>,
}

impl CompletionView<'_> {
    /// Refuses a completion whose encoding exceeds
    /// [`MAX_BOOTSTRAP_COMPLETION_BYTES`], the most its subscriber decodes.
    fn validate_size(&self) -> anyhow::Result<()> {
        let mut size = EncodedSize {
            written: 0,
            limit: MAX_BOOTSTRAP_COMPLETION_BYTES,
        };
        let encoded = rmp_serde::encode::write_named(&mut size, self);
        anyhow::ensure!(
            size.written <= size.limit,
            "bootstrap completion encodes to more than {MAX_BOOTSTRAP_COMPLETION_BYTES} bytes"
        );
        Ok(encoded?)
    }
}

/// Counts encoded bytes, failing once they exceed `limit`.
struct EncodedSize {
    written: usize,
    limit: usize,
}

impl std::io::Write for EncodedSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.written = self.written.saturating_add(bytes.len());
        if self.written > self.limit {
            return Err(std::io::Error::other("bootstrap completion size limit"));
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionState {
    session: BootstrapSessionId,
    state: Bytes,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Failure {
    session: BootstrapSessionId,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<crate::FailureKind>,
}

impl BootstrapMarker {
    /// Returns a marker of a session event.
    pub fn new(session: BootstrapSessionId, event: BootstrapSessionEvent) -> Self {
        Self { session, event }
    }

    /// Checks the event's bounds and identities.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid producer identities, too many watermarks, a
    /// completion whose encoding exceeds [`MAX_BOOTSTRAP_COMPLETION_BYTES`], or
    /// state or a failure reason outside its bounds.
    pub fn validate(&self) -> anyhow::Result<()> {
        match &self.event {
            BootstrapSessionEvent::Begin | BootstrapSessionEvent::Record => Ok(()),
            BootstrapSessionEvent::OutputComplete(cursor) => cursor.producer().validate(),
            BootstrapSessionEvent::ReplayFailed(BootstrapReplayError::EpochChanged {
                requested,
                current,
            }) => {
                requested.validate()?;
                current.validate()
            }
            BootstrapSessionEvent::Replay { .. }
            | BootstrapSessionEvent::ReplayFailed(_)
            | BootstrapSessionEvent::CatchUpFailed(_) => Ok(()),
            BootstrapSessionEvent::State { state } => validate_state(Some(state)),
            BootstrapSessionEvent::Complete { watermarks, state } => {
                anyhow::ensure!(
                    watermarks.len() <= MAX_BOOTSTRAP_SESSION_WATERMARKS,
                    "bootstrap session reports more than {MAX_BOOTSTRAP_SESSION_WATERMARKS} watermarks"
                );
                for watermark in watermarks {
                    watermark.validate()?;
                }
                validate_state(state.as_ref())?;
                CompletionView {
                    session: self.session,
                    watermarks,
                    state: state.as_ref(),
                }
                .validate_size()
            }
            BootstrapSessionEvent::Failed { reason, .. } => {
                anyhow::ensure!(
                    reason.len() <= MAX_BOOTSTRAP_FAILURE_REASON_BYTES,
                    "bootstrap failure reason exceeds {MAX_BOOTSTRAP_FAILURE_REASON_BYTES} bytes"
                );
                Ok(())
            }
        }
    }

    /// Encodes as an event-local control message.
    pub fn to_control(&self) -> anyhow::Result<ControlMessage> {
        self.validate()?;
        let session = Bytes::copy_from_slice(self.session.0.as_bytes());
        let (kind, payload) = match &self.event {
            BootstrapSessionEvent::Begin => (BOOTSTRAP_BEGIN, session),
            BootstrapSessionEvent::Record => (BOOTSTRAP_RECORD, session),
            BootstrapSessionEvent::Replay { control } => (
                OUTPUT_REPLAY,
                Bytes::from(rmp_serde::to_vec(&(
                    self.session,
                    control.as_ref().map(|c| (c.kind(), c.payload())),
                ))?),
            ),
            BootstrapSessionEvent::OutputComplete(cursor) => (
                OUTPUT_COMPLETE,
                Bytes::from(rmp_serde::to_vec_named(&(self.session, cursor))?),
            ),
            BootstrapSessionEvent::ReplayFailed(error) => (
                REPLAY_FAILED,
                Bytes::from(rmp_serde::to_vec_named(&(self.session, error))?),
            ),
            BootstrapSessionEvent::CatchUpFailed(failure) => (
                CATCH_UP_FAILED,
                Bytes::from(rmp_serde::to_vec_named(&(self.session, failure))?),
            ),
            BootstrapSessionEvent::State { state } => (
                BOOTSTRAP_STATE,
                Bytes::from(rmp_serde::to_vec_named(&SessionState {
                    session: self.session,
                    state: state.clone(),
                })?),
            ),
            BootstrapSessionEvent::Complete { watermarks, state } => (
                BOOTSTRAP_COMPLETE,
                Bytes::from(rmp_serde::to_vec_named(&CompletionView {
                    session: self.session,
                    watermarks,
                    state: state.as_ref(),
                })?),
            ),
            BootstrapSessionEvent::Failed { reason, kind } => (
                BOOTSTRAP_FAILED,
                Bytes::from(rmp_serde::to_vec_named(&Failure {
                    session: self.session,
                    reason: reason.clone(),
                    kind: *kind,
                })?),
            ),
        };
        Ok(ControlMessage::try_new(kind, payload)?)
    }

    /// Decodes a bootstrap control message; `None` for any other control kind.
    pub fn from_control(control: &ControlMessage) -> anyhow::Result<Option<Self>> {
        let session = |payload: &Bytes| -> anyhow::Result<BootstrapSessionId> {
            Ok(BootstrapSessionId(uuid::Uuid::from_slice(payload)?))
        };
        let marker = match control.kind() {
            BOOTSTRAP_BEGIN => Self::new(session(control.payload())?, BootstrapSessionEvent::Begin),
            BOOTSTRAP_RECORD => {
                Self::new(session(control.payload())?, BootstrapSessionEvent::Record)
            }
            OUTPUT_REPLAY => {
                let (session, original): (_, Option<(String, Bytes)>) =
                    rmp_serde::from_slice(control.payload())?;
                let control = original
                    .map(|(kind, payload)| ControlMessage::try_new(kind, payload))
                    .transpose()?;
                Self::new(session, BootstrapSessionEvent::Replay { control })
            }
            OUTPUT_COMPLETE => {
                let (session, cursor) = rmp_serde::from_slice(control.payload())?;
                Self::new(session, BootstrapSessionEvent::OutputComplete(cursor))
            }
            REPLAY_FAILED => {
                let (session, error) = rmp_serde::from_slice(control.payload())?;
                Self::new(session, BootstrapSessionEvent::ReplayFailed(error))
            }
            CATCH_UP_FAILED => {
                let (session, failure) = rmp_serde::from_slice(control.payload())?;
                Self::new(session, BootstrapSessionEvent::CatchUpFailed(failure))
            }
            BOOTSTRAP_STATE => {
                anyhow::ensure!(
                    control.payload().len() <= MAX_BOOTSTRAP_STATE_BYTES + 64,
                    "bootstrap state exceeds its size limit"
                );
                let value: SessionState = rmp_serde::from_slice(control.payload())?;
                Self::new(
                    value.session,
                    BootstrapSessionEvent::State { state: value.state },
                )
            }
            BOOTSTRAP_COMPLETE => {
                anyhow::ensure!(
                    control.payload().len() <= MAX_BOOTSTRAP_COMPLETION_BYTES,
                    "bootstrap completion exceeds {MAX_BOOTSTRAP_COMPLETION_BYTES} bytes"
                );
                let value: Completion = rmp_serde::from_slice(control.payload())?;
                Self::new(
                    value.session,
                    BootstrapSessionEvent::Complete {
                        watermarks: value.watermarks,
                        state: value.state,
                    },
                )
            }
            BOOTSTRAP_FAILED => {
                anyhow::ensure!(
                    control.payload().len() <= MAX_BOOTSTRAP_FAILURE_REASON_BYTES + 64,
                    "bootstrap failure exceeds its size limit"
                );
                let value: Failure = rmp_serde::from_slice(control.payload())?;
                Self::new(
                    value.session,
                    BootstrapSessionEvent::Failed {
                        reason: value.reason,
                        kind: value.kind,
                    },
                )
            }
            _ => return Ok(None),
        };
        marker.validate()?;
        Ok(Some(marker))
    }

    /// Reads the bootstrap marker carried by an envelope, if any.
    pub fn of(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        envelope
            .system()
            .control()
            .map_or(Ok(None), Self::from_control)
    }

    /// Returns a record-free envelope carrying a `begin`, `complete` or `failed` marker.
    pub fn envelope(
        &self,
        stream: StreamId,
        sequence: u64,
        schema: SchemaDescriptor,
    ) -> anyhow::Result<ChangeEnvelope> {
        anyhow::ensure!(
            !matches!(
                self.event,
                BootstrapSessionEvent::Record | BootstrapSessionEvent::Replay { .. }
            ),
            "a bootstrap record marker must tag an envelope"
        );
        let changes = ChangeSet::try_new(
            ChangeSetId::try_new(
                stream.as_str(),
                Bytes::copy_from_slice(&sequence.to_be_bytes()),
            )?,
            schema,
            Vec::new(),
        )?;
        Ok(ChangeEnvelope::new(
            emission_id(&stream, sequence)?,
            changes,
            SystemMetadata::new(stream, sequence).with_control(self.to_control()?),
        ))
    }

    /// Tags one snapshot record for delivery in `session`.
    pub fn tag_record(
        session: BootstrapSessionId,
        record: &ChangeEnvelope,
    ) -> anyhow::Result<ChangeEnvelope> {
        anyhow::ensure!(
            record.system().control().is_none(),
            "bootstrap snapshot records cannot carry event-local control"
        );
        Ok(ChangeEnvelope::new(
            record.id().clone(),
            record.changes().clone(),
            record
                .system()
                .as_ref()
                .clone()
                .with_control(Self::new(session, BootstrapSessionEvent::Record).to_control()?),
        ))
    }

    /// Removes the session tag from a delivered snapshot record.
    pub fn untag_record(record: &ChangeEnvelope) -> ChangeEnvelope {
        ChangeEnvelope::new(
            record.id().clone(),
            record.changes().clone(),
            record.system().as_ref().clone().without_control(),
        )
    }

    /// Tags a retained envelope as a replay record of the session, keeping its
    /// original control in the marker.
    ///
    /// # Errors
    ///
    /// Returns an error if the marker cannot be encoded as a control.
    pub fn tag_replay(
        session: BootstrapSessionId,
        retained: &ChangeEnvelope,
    ) -> anyhow::Result<ChangeEnvelope> {
        let marker = Self::new(
            session,
            BootstrapSessionEvent::Replay {
                control: retained.system().control().cloned(),
            },
        );
        Ok(retained.with_event_control(Some(marker.to_control()?)))
    }

    /// Removes the session tag from a delivered replay record, restoring its
    /// original control.
    pub fn untag_replay(
        record: &ChangeEnvelope,
        control: Option<ControlMessage>,
    ) -> ChangeEnvelope {
        record.with_event_control(control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> StreamId {
        StreamId::try_new("bootstrap/test").unwrap()
    }

    fn schema() -> SchemaDescriptor {
        crate::GraphChangeCodec::schema().descriptor().clone()
    }

    #[test]
    fn a_table_is_selected_by_any_requested_label() -> anyhow::Result<()> {
        // The database snapshots used to read a table only for a requested
        // node label; a table named as a relation label was skipped.
        let labels = BootstrapLabels::new(["items"], ["orders"])?;
        assert!(labels_select(Some(&labels), "items"));
        assert!(labels_select(Some(&labels), "orders"));
        assert!(!labels_select(Some(&labels), "address"));
        assert!(labels_select(None, "address"));
        Ok(())
    }

    #[test]
    fn markers_round_trip_through_control() -> anyhow::Result<()> {
        let session = BootstrapSessionId::new();
        let watermark = BootstrapWatermark {
            stream: stream(),
            source_id: Some(ComponentId::try_new(
                "00000000-0000-4000-8000-000000000001",
            )?),
            sequence: 7,
            position: Some(Bytes::from_static(b"cursor")),
            producer: None,
        };
        for event in [
            BootstrapSessionEvent::Begin,
            BootstrapSessionEvent::State {
                state: Bytes::from_static(b"handover"),
            },
            BootstrapSessionEvent::Complete {
                watermarks: vec![watermark],
                state: Some(Bytes::from_static(b"state")),
            },
            BootstrapSessionEvent::Failed {
                reason: "source unavailable".into(),
                kind: None,
            },
            BootstrapSessionEvent::Failed {
                reason: "connection refused".into(),
                kind: Some(crate::FailureKind::Transient),
            },
        ] {
            let marker = BootstrapMarker::new(session, event);
            let envelope = marker.envelope(stream(), 1, schema())?;
            assert!(envelope.changes().is_empty());
            assert_eq!(BootstrapMarker::of(&envelope)?, Some(marker));
        }
        Ok(())
    }

    #[test]
    fn records_are_tagged_and_untagged() -> anyhow::Result<()> {
        let session = BootstrapSessionId::new();
        let begin = BootstrapMarker::new(session, BootstrapSessionEvent::Begin).envelope(
            stream(),
            1,
            schema(),
        )?;
        let record = BootstrapMarker::untag_record(&begin);
        let tagged = BootstrapMarker::tag_record(session, &record)?;
        assert_eq!(
            BootstrapMarker::of(&tagged)?,
            Some(BootstrapMarker::new(session, BootstrapSessionEvent::Record))
        );
        assert_eq!(
            BootstrapMarker::untag_record(&tagged).system(),
            record.system()
        );
        assert!(BootstrapMarker::tag_record(session, &tagged).is_err());
        assert!(BootstrapMarker::new(session, BootstrapSessionEvent::Record)
            .envelope(stream(), 2, schema())
            .is_err());
        Ok(())
    }

    #[test]
    fn replay_restores_the_original_event_including_control_and_provenance() -> anyhow::Result<()> {
        let session = BootstrapSessionId::new();
        let parent = BootstrapMarker::new(session, BootstrapSessionEvent::Begin).envelope(
            stream(),
            1,
            schema(),
        )?;
        let output = StreamId::try_new("query/out")?;
        let producer = GraphProducerIdentity::new(
            "scope".into(),
            "graph".into(),
            ComponentId::try_new("00000000-0000-4000-8000-000000000001")?,
            output.clone(),
            1,
            true,
        )?;
        let mut retained = parent.derive(
            emission_id(&output, 19)?,
            parent.changes().clone(),
            SystemMetadata::new(output, 19).with_control(ControlMessage::try_new(
                "original",
                Bytes::from_static(b"value"),
            )?),
        );
        crate::GraphProducerProgress::annotate(&mut retained, &producer, 7)?;
        let framed = BootstrapMarker::tag_replay(session, &retained)?;
        let marker = BootstrapMarker::of(&framed)?.expect("replay marker");
        assert_eq!(marker.session, session);
        let BootstrapSessionEvent::Replay { control } = marker.event else {
            panic!("not a replay");
        };
        let restored = BootstrapMarker::untag_replay(&framed, control);
        assert_eq!(restored.id(), retained.id());
        assert_eq!(restored.system(), retained.system());
        assert_eq!(restored.lineage().unwrap().envelope_id(), parent.id());
        assert_eq!(restored.context_identity(), retained.context_identity());
        assert_eq!(
            crate::GraphProducerProgress::from_envelope(&restored)?,
            crate::GraphProducerProgress::from_envelope(&retained)?
        );
        Ok(())
    }

    #[test]
    fn limits_are_enforced() -> anyhow::Result<()> {
        let session = BootstrapSessionId::new();
        let oversized = BootstrapMarker::new(
            session,
            BootstrapSessionEvent::Failed {
                reason: "x".repeat(MAX_BOOTSTRAP_FAILURE_REASON_BYTES + 1),
                kind: None,
            },
        );
        assert!(oversized.to_control().is_err());
        let state = BootstrapMarker::new(
            session,
            BootstrapSessionEvent::Complete {
                watermarks: Vec::new(),
                state: Some(Bytes::from(vec![0; MAX_BOOTSTRAP_STATE_BYTES + 1])),
            },
        );
        assert!(state.to_control().is_err());
        let request = BootstrapRequest {
            session,
            subscriber: ComponentId::try_new("00000000-0000-4000-8000-000000000002")?,
            input_port: PortId::try_new("bootstrap")?,
            output_port: PortId::try_new("bootstrap")?,
            persistent: false,
            state: Some(Bytes::new()),
            origin: None,
            resume: false,
            replay_after: None,
            labels: None,
            catch_up_after: None,
        };
        assert!(request.validate().is_err());
        let unrelated = ControlMessage::try_new("checkpoint", Bytes::new())?;
        assert_eq!(BootstrapMarker::from_control(&unrelated)?, None);
        Ok(())
    }

    #[test]
    fn a_completion_is_sent_only_when_its_subscriber_can_decode_it() -> anyhow::Result<()> {
        let session = BootstrapSessionId::new();
        let source = ComponentId::try_new("00000000-0000-4000-8000-000000000001")?;
        let watermarks = |count: usize| -> anyhow::Result<Vec<BootstrapWatermark>> {
            (0..count)
                .map(|index| {
                    Ok(BootstrapWatermark {
                        stream: StreamId::try_new(format!("bootstrap/{index:03}"))?,
                        source_id: Some(source.clone()),
                        sequence: 7,
                        position: Some(Bytes::from(vec![0; crate::MAX_SOURCE_POSITION_BYTES])),
                        producer: None,
                    })
                })
                .collect()
        };
        let completion = |watermarks: Vec<BootstrapWatermark>, state: usize| {
            BootstrapMarker::new(
                session,
                BootstrapSessionEvent::Complete {
                    watermarks,
                    state: (state > 0).then(|| Bytes::from(vec![0; state])),
                },
            )
        };
        // Every watermark is valid, but 33 full-size positions encode past
        // the decoder's limit: the sender refuses them.
        let oversized = completion(watermarks(33)?, 0);
        assert!(oversized.validate().is_err());
        assert!(oversized.to_control().is_err());
        // The state fills 32 full-size positions up to the limit exactly.
        let probe = completion(watermarks(32)?, 1_000).to_control()?;
        let exact = 1_000 + MAX_BOOTSTRAP_COMPLETION_BYTES - probe.payload().len();
        assert!((256..=MAX_BOOTSTRAP_STATE_BYTES).contains(&exact));
        let fits = completion(watermarks(32)?, exact);
        let control = fits.to_control()?;
        assert_eq!(control.payload().len(), MAX_BOOTSTRAP_COMPLETION_BYTES);
        assert_eq!(BootstrapMarker::from_control(&control)?, Some(fits));
        let over = completion(watermarks(32)?, exact + 1);
        assert!(over.validate().is_err());
        assert!(over.to_control().is_err());
        Ok(())
    }

    #[test]
    fn request_round_trips_through_serde() -> anyhow::Result<()> {
        let request = BootstrapRequest {
            session: BootstrapSessionId::new(),
            subscriber: ComponentId::try_new("00000000-0000-4000-8000-000000000002")?,
            input_port: PortId::try_new("bootstrap")?,
            output_port: PortId::try_new("snapshot")?,
            persistent: true,
            state: Some(Bytes::from_static(b"resume")),
            origin: Some(ComponentId::try_new(
                "00000000-0000-4000-8000-000000000003",
            )?),
            resume: true,
            replay_after: None,
            labels: Some(BootstrapLabels::new(["Person"], ["KNOWS"])?),
            catch_up_after: None,
        };
        request.validate()?;
        let decoded: BootstrapRequest = serde_json::from_slice(&serde_json::to_vec(&request)?)?;
        assert_eq!(decoded, request);
        Ok(())
    }

    #[test]
    fn a_catch_up_request_is_persistent_and_exclusive_with_resume_and_output_replay(
    ) -> anyhow::Result<()> {
        let source = ComponentId::try_new("00000000-0000-4000-8000-000000000001")?;
        let checkpoint = drasi_core_types::interface::SourceCheckpoint::new(
            7,
            Some(Bytes::from_static(b"position")),
        );
        let request = BootstrapRequest {
            session: BootstrapSessionId::new(),
            subscriber: ComponentId::try_new("00000000-0000-4000-8000-000000000002")?,
            input_port: PortId::try_new("bootstrap")?,
            output_port: PortId::try_new("snapshot")?,
            persistent: true,
            state: Some(Bytes::from_static(b"handover")),
            origin: None,
            resume: false,
            replay_after: None,
            labels: None,
            catch_up_after: Some(Box::new(SourceCatchUp::new(source.clone(), &checkpoint))),
        };
        request.validate()?;
        assert_eq!(
            request
                .catch_up_after
                .as_ref()
                .map(|after| after.checkpoint()),
            Some(checkpoint)
        );
        let decoded: BootstrapRequest = serde_json::from_slice(&serde_json::to_vec(&request)?)?;
        assert_eq!(decoded, request);
        for invalid in [
            BootstrapRequest {
                persistent: false,
                state: None,
                ..request.clone()
            },
            BootstrapRequest {
                resume: true,
                ..request.clone()
            },
            BootstrapRequest {
                catch_up_after: Some(Box::new(SourceCatchUp {
                    source,
                    sequence: 1,
                    position: Some(Bytes::from(vec![0; crate::MAX_SOURCE_POSITION_BYTES + 1])),
                })),
                ..request.clone()
            },
        ] {
            assert!(invalid.validate().is_err(), "{invalid:?}");
        }
        Ok(())
    }

    #[test]
    fn catch_up_failures_stay_typed_across_the_edge() -> anyhow::Result<()> {
        let session = BootstrapSessionId::new();
        for failure in [
            CatchUpFailure::Unsupported,
            CatchUpFailure::PositionUnavailable,
        ] {
            let marker =
                BootstrapMarker::new(session, BootstrapSessionEvent::CatchUpFailed(failure));
            let envelope = marker.envelope(stream(), 3, schema())?;
            assert_eq!(BootstrapMarker::of(&envelope)?, Some(marker));
        }
        Ok(())
    }

    #[test]
    fn labels_restrict_selection_and_are_bounded() -> anyhow::Result<()> {
        let labels = BootstrapLabels::new(["Person"], ["KNOWS"])?;
        assert!(labels_select(Some(&labels), "Person"));
        assert!(labels_select(Some(&labels), "KNOWS"));
        assert!(!labels_select(Some(&labels), "Order"));
        assert!(
            labels_select(None, "Order"),
            "no request selects everything"
        );
        let empty = BootstrapLabels::default();
        assert!(
            !labels_select(Some(&empty), "Person"),
            "an empty request is a real restriction"
        );
        assert!(BootstrapLabels::new([""], Vec::<String>::new()).is_err());
        assert!(BootstrapLabels::new(
            ["x".repeat(MAX_BOOTSTRAP_LABEL_BYTES + 1)],
            Vec::<String>::new()
        )
        .is_err());
        Ok(())
    }
}
