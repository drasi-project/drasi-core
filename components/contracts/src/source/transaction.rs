// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! A complete source transaction is ordinary graph data: its operations are the
//! standard `GraphChangeCodec` records. Completeness is a separate, scoped
//! annotation bound to the envelope's own logical `ChangeSetId`, exactly like a
//! query projection. The graph schema alone never means "complete transaction".

use std::{
    num::{NonZeroU64, NonZeroUsize},
    sync::Arc,
    time::Duration,
};

use bincode::Options;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_core_types::models::SourceChange;
use serde::{Deserialize, Serialize};

use crate::{
    ChangeEnvelope, ChangeOperation, ChangeSet, ChangeSetId, ComponentId, ContextEntry,
    ContextValue, ContractError, GraphChangeCodec, GraphCodecError, Record, RecordId, RecordImage,
    Schema, StreamId, SystemMetadata, UpdateSemantics,
};

const TRANSACTION_CONTEXT: &str = "drasi.source-transaction.v1";
const REPLAY_CONTEXT: &str = "drasi.source-transaction-replay.v1";
const CONTEXT_VERSION: u32 = 1;

/// Fixed bincode framing of the private prepared-storage encoding: the version,
/// three length prefixes and the operation count, then a tag and two length
/// prefixes per operation. Record and metadata bytes are counted separately.
const STORED_FRAME_OVERHEAD: usize = 36;
const STORED_OPERATION_OVERHEAD: usize = 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayProgress {
    version: u32,
    source_id: ComponentId,
    transaction_id: Vec<u8>,
    sequence: u64,
}

/// The explicit completion marker. It is valid only for the logical change set
/// named here; an annotation inherited by any other change set is history.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TransactionContext {
    version: u32,
    change_set_namespace: String,
    #[serde(with = "hex")]
    change_set_value: Vec<u8>,
    source_id: ComponentId,
    #[serde(with = "hex")]
    transaction_id: Vec<u8>,
    #[serde(with = "hex")]
    position: Vec<u8>,
    operations: u64,
    complete: bool,
}

/// Just enough of a marker to decide whether it belongs to the current change set.
#[derive(Deserialize)]
struct ContextScope {
    change_set_namespace: String,
    #[serde(with = "hex")]
    change_set_value: Vec<u8>,
}

impl ContextScope {
    fn is_current(&self, id: &ChangeSetId) -> bool {
        self.change_set_namespace == id.namespace() && self.change_set_value == id.value()[..]
    }
}

mod hex {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    #[allow(clippy::ptr_arg)]
    pub(super) fn serialize<S: Serializer>(
        bytes: &Vec<u8>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            text.push(DIGITS[usize::from(byte >> 4)] as char);
            text.push(DIGITS[usize::from(byte & 15)] as char);
        }
        serializer.serialize_str(&text)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        fn nibble<E: Error>(digit: u8) -> Result<u8, E> {
            match digit {
                b'0'..=b'9' => Ok(digit - b'0'),
                b'a'..=b'f' => Ok(digit - b'a' + 10),
                _ => Err(E::custom("expected lowercase hexadecimal")),
            }
        }
        let text = String::deserialize(deserializer)?;
        if text.len() % 2 != 0 {
            return Err(D::Error::custom("odd hexadecimal length"));
        }
        text.as_bytes()
            .chunks(2)
            .map(|pair| Ok(nibble::<D::Error>(pair[0])? << 4 | nibble::<D::Error>(pair[1])?))
            .collect()
    }
}

/// Explicit admission bounds for opt-in complete-source-transaction processing.
/// Bytes count the complete graph wire data: the identity and payload of every
/// operation record plus the source id, transaction id and commit position.
/// Neither transport framing nor the private prepared-storage framing counts.
/// The pipe's envelope limit is an additional bound, never a fragmentation hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTransactionLimits {
    pub max_changes: NonZeroUsize,
    pub max_bytes: NonZeroUsize,
    pub max_duration_ms: NonZeroU64,
}

impl SourceTransactionLimits {
    pub fn duration(self) -> Duration {
        Duration::from_millis(self.max_duration_ms.get())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceTransactionLimit {
    Changes,
    Bytes,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SourceTransactionError {
    #[error("source transaction exceeds its {limit}-unit {kind:?} limit")]
    Limit {
        kind: SourceTransactionLimit,
        limit: usize,
    },
    #[error("source transaction exceeded its assembly/processing deadline")]
    Deadline,
    #[error("source transaction deadline is not representable")]
    InvalidDeadline,
    #[error("failed transaction assembly cannot publish its partial changes")]
    Interrupted,
    #[error("source transaction identity is empty, oversized or inconsistent")]
    Identity,
    #[error("source transaction requires a nonempty, supported commit position")]
    Position,
    #[error("source transaction contains a change from another source")]
    MixedSources,
    #[error("source transaction cannot contain a scheduled query notification")]
    ScheduledChange,
    #[error("source transaction contains a malformed change: {0}")]
    InvalidChange(#[from] drasi_core_types::models::SourceChangeError),
    #[error("expected one complete source transaction, not a fragment or control event")]
    Envelope,
    #[error("the envelope has no current complete source transaction marker")]
    Unmarked,
    #[error(transparent)]
    Contract(#[from] ContractError),
    #[error("invalid source transaction graph data: {0}")]
    Graph(Box<GraphCodecError>),
    #[error("invalid source transaction frame: {0}")]
    Encoding(#[from] Box<bincode::ErrorKind>),
    #[error("invalid source transaction context: {0}")]
    Context(#[from] serde_json::Error),
}

impl From<GraphCodecError> for SourceTransactionError {
    fn from(error: GraphCodecError) -> Self {
        Self::Graph(Box::new(error))
    }
}

fn validate_change(
    source: &ComponentId,
    change: &SourceChange,
) -> Result<(), SourceTransactionError> {
    if matches!(change, SourceChange::Future { .. }) {
        return Err(SourceTransactionError::ScheduledChange);
    }
    if change.reference().namespace.as_ref() != source.as_str() {
        return Err(SourceTransactionError::MixedSources);
    }
    change.validate()?;
    Ok(())
}

fn validate_transaction_metadata(
    transaction_id: &[u8],
    position: &[u8],
) -> Result<(), SourceTransactionError> {
    if transaction_id.is_empty() || transaction_id.len() > 256 {
        return Err(SourceTransactionError::Identity);
    }
    if position.is_empty() || position.len() > crate::MAX_SOURCE_POSITION_BYTES {
        return Err(SourceTransactionError::Position);
    }
    Ok(())
}

fn record_bytes(record: &Record) -> u64 {
    (record.identity().value().len() + record.payload().len()) as u64
}

fn operation_bytes(operation: &ChangeOperation) -> u64 {
    match operation {
        ChangeOperation::Added { after, .. } => record_bytes(after),
        ChangeOperation::Updated { before, after, .. } => {
            before.as_ref().map_or(0, record_bytes) + record_bytes(after)
        }
        ChangeOperation::Deleted {
            identity, before, ..
        } => identity.identity().value().len() as u64 + before.as_ref().map_or(0, record_bytes),
    }
}

fn metadata_bytes(source_id: &ComponentId, transaction_id: &[u8], position: &[u8]) -> u64 {
    (source_id.as_str().len() + transaction_id.len() + position.len()) as u64
}

/// The complete group as validated graph operations plus its decoded changes.
struct Group {
    source_id: ComponentId,
    transaction_id: Bytes,
    position: Bytes,
    changes: Vec<SourceChange>,
    operations: Vec<ChangeOperation>,
}

impl Group {
    fn wire_bytes(&self) -> u64 {
        self.operations.iter().map(operation_bytes).fold(
            metadata_bytes(&self.source_id, &self.transaction_id, &self.position),
            u64::saturating_add,
        )
    }

    fn check_limits(&self, limits: SourceTransactionLimits) -> Result<(), SourceTransactionError> {
        if self.operations.len() > limits.max_changes.get() {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Changes,
                limit: limits.max_changes.get(),
            });
        }
        if self.wire_bytes() > limits.max_bytes.get() as u64 {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Bytes,
                limit: limits.max_bytes.get(),
            });
        }
        Ok(())
    }
}

/// Private prepared-storage encoding. It carries the same graph records the wire
/// carries, with the image implied by the operation kind, so restoring a group
/// passes through the standard graph record validator rather than a second schema.
#[derive(Serialize, Deserialize)]
struct StoredFrame {
    version: u32,
    source_id: ComponentId,
    transaction_id: Vec<u8>,
    position: Vec<u8>,
    operations: Vec<StoredOperation>,
}

#[derive(Serialize, Deserialize)]
enum StoredOperation {
    Added(StoredRecord),
    Replaced(StoredRecord),
    Patched(StoredRecord),
    Deleted(StoredRecord),
}

#[derive(Serialize, Deserialize)]
struct StoredRecord {
    identity: Vec<u8>,
    payload: Vec<u8>,
}

impl StoredOperation {
    fn from_operation(operation: &ChangeOperation) -> Result<Self, SourceTransactionError> {
        let stored = |record: &Record| StoredRecord {
            identity: record.identity().value().to_vec(),
            payload: record.payload().to_vec(),
        };
        Ok(match operation {
            ChangeOperation::Added { after, .. } => Self::Added(stored(after)),
            ChangeOperation::Updated {
                before: None,
                after,
                semantics: UpdateSemantics::Replace,
                ..
            } => Self::Replaced(stored(after)),
            ChangeOperation::Updated {
                before: None,
                after,
                semantics: UpdateSemantics::Patch,
                ..
            } => Self::Patched(stored(after)),
            ChangeOperation::Deleted {
                before: Some(before),
                ..
            } => Self::Deleted(stored(before)),
            _ => return Err(SourceTransactionError::Envelope),
        })
    }

    fn into_operation(self, ordinal: u64) -> Result<ChangeOperation, SourceTransactionError> {
        let schema = GraphChangeCodec::schema();
        let record = |stored: StoredRecord, image| {
            Record::try_new(
                &schema,
                RecordId::try_new(
                    crate::wire::graph_codec::GRAPH_IDENTITY,
                    Bytes::from(stored.identity),
                )?,
                image,
                Bytes::from(stored.payload),
            )
        };
        Ok(match self {
            Self::Added(stored) => ChangeOperation::Added {
                ordinal,
                after: record(stored, RecordImage::Full)?,
            },
            Self::Replaced(stored) => ChangeOperation::Updated {
                ordinal,
                before: None,
                after: record(stored, RecordImage::Full)?,
                semantics: UpdateSemantics::Replace,
            },
            Self::Patched(stored) => ChangeOperation::Updated {
                ordinal,
                before: None,
                after: record(stored, RecordImage::Patch)?,
                semantics: UpdateSemantics::Patch,
            },
            Self::Deleted(stored) => {
                let before = record(stored, RecordImage::Partial)?;
                ChangeOperation::Deleted {
                    ordinal,
                    identity: before.reference().clone(),
                    before: Some(before),
                }
            }
        })
    }
}

/// Decodes ordered operations into changes and validates each one for `source`.
/// `event_time` supplies the time identity-only deletions need, if any.
fn changes_from_operations(
    source: &ComponentId,
    operations: &[ChangeOperation],
    event_time: &dyn Fn() -> Result<u64, GraphCodecError>,
) -> Result<Vec<SourceChange>, SourceTransactionError> {
    let changes: Vec<SourceChange> = GraphChangeCodec::decode_operations(operations, event_time)?
        .into_iter()
        .map(|(_, change)| change)
        .collect();
    for change in &changes {
        validate_change(source, change)?;
    }
    Ok(changes)
}

/// An incomplete assembly has no envelope/serialization API. After any rejected
/// change it remains poisoned; restarting from the last committed cursor is
/// required instead of publishing a prefix with a higher limit.
pub struct SourceTransactionBuilder {
    source_id: ComponentId,
    changes: Vec<SourceChange>,
    operations: Vec<ChangeOperation>,
    operation_bytes: u64,
    limits: SourceTransactionLimits,
    deadline: tokio::time::Instant,
    failed: bool,
}

impl SourceTransactionBuilder {
    pub fn new(
        source_id: &ComponentId,
        limits: SourceTransactionLimits,
    ) -> Result<Self, SourceTransactionError> {
        let deadline = tokio::time::Instant::now()
            .checked_add(limits.duration())
            .ok_or(SourceTransactionError::InvalidDeadline)?;
        Ok(Self {
            source_id: source_id.clone(),
            changes: Vec::new(),
            operations: Vec::new(),
            operation_bytes: 0,
            limits,
            deadline,
            failed: false,
        })
    }

    /// Returns the deadline of the group being assembled.
    ///
    /// The source must also select on this deadline while waiting for input.
    /// Checking only when another row arrives would leave idle assembly unbounded.
    pub fn deadline(&self) -> tokio::time::Instant {
        self.deadline
    }

    pub fn check_deadline(&mut self) -> Result<(), SourceTransactionError> {
        if self.failed {
            return Err(SourceTransactionError::Interrupted);
        }
        if tokio::time::Instant::now() >= self.deadline {
            self.failed = true;
            return Err(SourceTransactionError::Deadline);
        }
        Ok(())
    }

    pub fn push(&mut self, change: SourceChange) -> Result<(), SourceTransactionError> {
        self.check_deadline()?;
        let result = self.admit(&change);
        if result.is_err() {
            self.failed = true;
        }
        let (operation, bytes) = result?;
        self.check_deadline()?;
        self.operation_bytes = bytes;
        self.operations.push(operation);
        self.changes.push(change);
        Ok(())
    }

    fn admit(
        &self,
        change: &SourceChange,
    ) -> Result<(ChangeOperation, u64), SourceTransactionError> {
        if self.changes.len() == self.limits.max_changes.get() {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Changes,
                limit: self.limits.max_changes.get(),
            });
        }
        validate_change(&self.source_id, change)?;
        let operation = GraphChangeCodec::encode_operation(self.changes.len() as u64, change)?;
        let total = self
            .operation_bytes
            .saturating_add(operation_bytes(&operation));
        if total.saturating_add(self.source_id.as_str().len() as u64)
            > self.limits.max_bytes.get() as u64
        {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Bytes,
                limit: self.limits.max_bytes.get(),
            });
        }
        Ok((operation, total))
    }

    /// Publishes the assembled transaction. Call only after the upstream
    /// commit is known. Returning a value does not
    /// acknowledge the upstream transaction; the configured completion boundary
    /// owns that decision. Failure consumes the assembly without publishing it.
    pub fn commit(
        self,
        transaction_id: Bytes,
        position: Bytes,
    ) -> Result<SourceTransaction, SourceTransactionError> {
        Ok(self.prepare(transaction_id, position)?.confirm_committed())
    }

    /// Validates and stages a complete group before a source-owned database commit.
    /// The prepared value has no envelope API. Store its bytes in the same
    /// database transaction as the source changes, then confirm only after commit.
    pub fn prepare(
        mut self,
        transaction_id: Bytes,
        position: Bytes,
    ) -> Result<PreparedSourceTransaction, SourceTransactionError> {
        self.check_deadline()?;
        validate_transaction_metadata(&transaction_id, &position)?;
        let group = Group {
            source_id: self.source_id,
            transaction_id,
            position,
            changes: self.changes,
            operations: self.operations,
        };
        group.check_limits(self.limits)?;
        if tokio::time::Instant::now() >= self.deadline {
            return Err(SourceTransactionError::Deadline);
        }
        Ok(PreparedSourceTransaction { group })
    }
}

/// Inert source-transaction storage, not evidence that the source has committed.
pub struct PreparedSourceTransaction {
    group: Group,
}

impl PreparedSourceTransaction {
    pub fn encode(&self) -> Result<Bytes, SourceTransactionError> {
        let frame = StoredFrame {
            version: CONTEXT_VERSION,
            source_id: self.group.source_id.clone(),
            transaction_id: self.group.transaction_id.to_vec(),
            position: self.group.position.to_vec(),
            operations: self
                .group
                .operations
                .iter()
                .map(StoredOperation::from_operation)
                .collect::<Result<_, _>>()?,
        };
        Ok(Bytes::from(bincode::serialize(&frame)?))
    }

    /// Confirms that the source transaction containing these changes
    /// committed; call it only then.
    /// The pre-commit admission deadline no longer applies to committed data.
    pub fn confirm_committed(self) -> SourceTransaction {
        SourceTransaction { group: self.group }
    }
}

/// One committed, bounded group. Its operations are ordinary graph records in
/// one change set, and only an envelope carrying the scoped completion marker
/// is a complete transaction.
pub struct SourceTransaction {
    group: Group,
}

impl SourceTransaction {
    pub fn source_id(&self) -> &ComponentId {
        &self.group.source_id
    }

    pub fn transaction_id(&self) -> &[u8] {
        &self.group.transaction_id
    }

    pub fn position(&self) -> &[u8] {
        &self.group.position
    }

    pub fn into_changes(self) -> Vec<SourceChange> {
        self.group.changes
    }

    /// Retains the upstream logical position while assigning a fresh transport
    /// sequence on every emission, including replays within the same graph.
    pub fn into_replay_envelope(
        self,
        stream: StreamId,
        source_sequence: u64,
        transport_sequence: u64,
        timestamp: DateTime<Utc>,
    ) -> Result<ChangeEnvelope, SourceTransactionError> {
        if source_sequence == 0 {
            return Err(SourceTransactionError::Identity);
        }
        let progress = ReplayProgress {
            version: CONTEXT_VERSION,
            source_id: self.group.source_id.clone(),
            transaction_id: self.group.transaction_id.to_vec(),
            sequence: source_sequence,
        };
        let mut envelope = self.into_envelope(stream, transport_sequence, timestamp)?;
        envelope.append_annotation(ContextEntry::try_new(
            progress.source_id.clone(),
            REPLAY_CONTEXT,
            ContextValue::Bytes(Arc::from(serde_json::to_vec(&progress)?)),
        )?)?;
        Ok(envelope)
    }

    /// Returns the only constructor of a completion marker: the whole validated group
    /// becomes one standard graph change set, marked for that change set alone.
    pub fn into_envelope(
        self,
        stream: StreamId,
        sequence: u64,
        timestamp: DateTime<Utc>,
    ) -> Result<ChangeEnvelope, SourceTransactionError> {
        let Group {
            source_id,
            transaction_id,
            position,
            operations,
            ..
        } = self.group;
        let id = ChangeSetId::try_new(
            stream.as_str(),
            Bytes::copy_from_slice(&sequence.to_be_bytes()),
        )?;
        let context = TransactionContext {
            version: CONTEXT_VERSION,
            change_set_namespace: id.namespace().to_owned(),
            change_set_value: id.value().to_vec(),
            source_id,
            transaction_id: transaction_id.to_vec(),
            position: position.to_vec(),
            operations: operations.len() as u64,
            complete: true,
        };
        let changes = ChangeSet::try_new(
            id,
            GraphChangeCodec::schema().descriptor().clone(),
            operations,
        )?;
        let mut envelope = ChangeEnvelope::new(
            crate::emission_id(&stream, sequence)?,
            changes,
            SystemMetadata::new(stream, sequence)
                .with_timestamp(timestamp)
                .with_source_position(position),
        );
        envelope.append_annotation(ContextEntry::try_new(
            context.source_id.clone(),
            TRANSACTION_CONTEXT,
            ContextValue::Bytes(Arc::from(serde_json::to_vec(&context)?)),
        )?)?;
        Ok(envelope)
    }
}

/// Identity of a current, valid complete-transaction marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceTransactionMetadata {
    source_id: ComponentId,
    transaction_id: Bytes,
    position: Bytes,
    operations: usize,
}

impl SourceTransactionMetadata {
    pub fn source_id(&self) -> &ComponentId {
        &self.source_id
    }

    pub fn transaction_id(&self) -> &[u8] {
        &self.transaction_id
    }

    pub fn position(&self) -> &[u8] {
        &self.position
    }

    pub fn operations(&self) -> usize {
        self.operations
    }
}

struct Current {
    metadata: SourceTransactionMetadata,
    replay: Option<u64>,
}

pub struct SourceTransactionCodec;

impl SourceTransactionCodec {
    /// Restores bytes read from a committed source-owned transaction journal.
    /// The caller, not the codec, must establish the journal's commit boundary.
    pub fn decode_committed(
        payload: &[u8],
        limits: SourceTransactionLimits,
    ) -> Result<SourceTransaction, SourceTransactionError> {
        let ceiling = limits
            .max_bytes
            .get()
            .saturating_add(
                limits
                    .max_changes
                    .get()
                    .saturating_mul(STORED_OPERATION_OVERHEAD),
            )
            .saturating_add(STORED_FRAME_OVERHEAD);
        if payload.len() > ceiling {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Bytes,
                limit: limits.max_bytes.get(),
            });
        }
        let frame: StoredFrame = bincode::options()
            .with_fixint_encoding()
            .with_limit(payload.len() as u64)
            .reject_trailing_bytes()
            .deserialize(payload)?;
        if frame.version != CONTEXT_VERSION {
            return Err(SourceTransactionError::Identity);
        }
        validate_transaction_metadata(&frame.transaction_id, &frame.position)?;
        if frame.operations.len() > limits.max_changes.get() {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Changes,
                limit: limits.max_changes.get(),
            });
        }
        let operations = frame
            .operations
            .into_iter()
            .enumerate()
            .map(|(ordinal, operation)| operation.into_operation(ordinal as u64))
            .collect::<Result<Vec<_>, _>>()?;
        // Stored groups carry only metadata deletions, so no event time exists.
        let changes = changes_from_operations(&frame.source_id, &operations, &|| {
            Err(GraphCodecError::MissingEventTime)
        })?;
        let group = Group {
            source_id: frame.source_id,
            transaction_id: Bytes::from(frame.transaction_id),
            position: Bytes::from(frame.position),
            changes,
            operations,
        };
        group.check_limits(limits)?;
        Ok(SourceTransaction { group })
    }

    /// Returns the schema of complete transactions: the standard graph schema.
    ///
    /// The marker, not the schema, distinguishes one; see [`Self::metadata`].
    pub fn schema() -> Arc<Schema> {
        GraphChangeCodec::schema()
    }

    /// Returns whether the envelope carries a current, valid completion marker for its
    /// own change set. A matching schema, an inherited marker or a malformed one
    /// is not a complete transaction.
    pub fn is_complete_transaction(envelope: &ChangeEnvelope) -> bool {
        matches!(Self::metadata(envelope), Ok(Some(_)))
    }

    /// Returns the current marker, `Ok(None)` when absent or inherited from another
    /// logical change set, or an error when the current marker is malformed,
    /// duplicated or contradicts the envelope.
    pub fn metadata(
        envelope: &ChangeEnvelope,
    ) -> Result<Option<SourceTransactionMetadata>, SourceTransactionError> {
        Ok(Self::current(envelope)?.map(|current| current.metadata))
    }

    /// Decodes exactly one complete transaction. An envelope without its own
    /// current marker is rejected, however well formed its graph records are.
    pub fn decode(
        envelope: &ChangeEnvelope,
        limits: SourceTransactionLimits,
    ) -> Result<SourceTransaction, SourceTransactionError> {
        let metadata = Self::metadata(envelope)?.ok_or(SourceTransactionError::Unmarked)?;
        let operations = envelope.changes().operations();
        if operations.len() > limits.max_changes.get() {
            return Err(SourceTransactionError::Limit {
                kind: SourceTransactionLimit::Changes,
                limit: limits.max_changes.get(),
            });
        }
        let mut group = Group {
            source_id: metadata.source_id,
            transaction_id: metadata.transaction_id,
            position: metadata.position,
            changes: Vec::new(),
            operations: operations.to_vec(),
        };
        group.check_limits(limits)?;
        let time = envelope
            .system()
            .timestamp()
            .and_then(|timestamp| u64::try_from(timestamp.timestamp_millis()).ok());
        group.changes = changes_from_operations(&group.source_id, operations, &|| {
            time.ok_or(GraphCodecError::MissingEventTime)
        })?;
        Ok(SourceTransaction { group })
    }

    pub fn replay_progress(
        envelope: &ChangeEnvelope,
    ) -> Result<Option<(ComponentId, u64)>, SourceTransactionError> {
        Ok(Self::current(envelope)?.and_then(|current| {
            current
                .replay
                .map(|sequence| (current.metadata.source_id, sequence))
        }))
    }

    fn current(envelope: &ChangeEnvelope) -> Result<Option<Current>, SourceTransactionError> {
        let mut replay = Vec::new();
        let mut entries = envelope.annotations().entries();
        let entry = loop {
            match entries.next() {
                None => return Ok(None),
                Some(entry) if entry.key() == TRANSACTION_CONTEXT => break entry,
                Some(entry) if entry.key() == REPLAY_CONTEXT => replay.push(entry),
                Some(_) => {}
            }
        };
        let id = envelope.changes().id();
        let bytes = Self::bytes(&entry)?;
        let scope: ContextScope = serde_json::from_slice(&bytes)?;
        if !scope.is_current(id) {
            return Ok(None);
        }
        let older_is_current = entries
            .filter(|older| older.key() == TRANSACTION_CONTEXT)
            .any(|older| {
                Self::bytes(&older)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<ContextScope>(&bytes).ok())
                    .is_some_and(|scope| scope.is_current(id))
            });
        if older_is_current || replay.len() > 1 {
            return Err(SourceTransactionError::Identity);
        }
        let context: TransactionContext = serde_json::from_slice(&bytes)?;
        if context.version != CONTEXT_VERSION
            || !context.complete
            || entry.contributor() != &context.source_id
        {
            return Err(SourceTransactionError::Identity);
        }
        validate_transaction_metadata(&context.transaction_id, &context.position)?;
        crate::data::validate_schema(
            GraphChangeCodec::schema().descriptor(),
            envelope.changes().schema(),
        )?;
        if envelope.system().control().is_some()
            || context.operations != envelope.changes().operations().len() as u64
        {
            return Err(SourceTransactionError::Envelope);
        }
        if envelope.system().source_position().map(Bytes::as_ref)
            != Some(context.position.as_slice())
        {
            return Err(SourceTransactionError::Position);
        }
        let replay = replay
            .pop()
            .map(|entry| Self::replay_sequence(&entry, &context))
            .transpose()?;
        Ok(Some(Current {
            metadata: SourceTransactionMetadata {
                operations: envelope.changes().operations().len(),
                source_id: context.source_id,
                transaction_id: Bytes::from(context.transaction_id),
                position: Bytes::from(context.position),
            },
            replay,
        }))
    }

    fn replay_sequence(
        entry: &ContextEntry,
        context: &TransactionContext,
    ) -> Result<u64, SourceTransactionError> {
        let progress: ReplayProgress = serde_json::from_slice(&Self::bytes(entry)?)?;
        if progress.version != CONTEXT_VERSION
            || progress.sequence == 0
            || entry.contributor() != &progress.source_id
            || progress.source_id != context.source_id
            || progress.transaction_id != context.transaction_id
        {
            return Err(SourceTransactionError::Identity);
        }
        Ok(progress.sequence)
    }

    fn bytes(entry: &ContextEntry) -> Result<Arc<[u8]>, SourceTransactionError> {
        match entry.value() {
            ContextValue::Bytes(bytes) => Ok(bytes),
            _ => Err(SourceTransactionError::Identity),
        }
    }
}

#[cfg(test)]
mod tests;
