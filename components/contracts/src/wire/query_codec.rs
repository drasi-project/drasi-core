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

//! Query output on the ordinary graph-change contract.
//!
//! A query row is a standard graph node (`ElementImage::Node`) published with
//! [`GraphChangeCodec`]; generic graph subscribers need nothing from this module.
//! Query-facing facts that are not node data (row kind, grouping keys, default
//! flags, ordinals) travel in one projection-context annotation scoped to the
//! logical change set it was written for. An inherited annotation from an
//! upstream output is therefore never read as the current output's context.

use std::{collections::HashMap, sync::Arc};

use bincode::Options;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_core_types::evaluation::context::{QueryPartEvaluationContext, QueryVariables};
use drasi_core_types::interface::{IndexError, RowMutation};
use serde::{Deserialize, Serialize};

use crate::{
    graph::exchange::QueryResult, internal::typed_change, profiling::ProfilingMetadata,
    ElementImage, GraphChangeCodec, GraphCodecError, ResultNodeError, ResultNodeProjector,
    ResultOperationMetadata,
};

use crate::{
    ChangeEnvelope, ChangeOperation, ChangeOrdering, ChangeSet, ChangeSetId, ComponentId,
    ContextEntry, ContextValue, ContractError, Record, RecordId, Schema, StreamId, SystemMetadata,
    UpdateSemantics,
};

pub const QUERY_METADATA: &str = "drasi.query-output.v1";
pub const QUERY_PROJECTION: &str = "drasi.query-projection.v1";
const QUERY_SEQUENCE: &str = "drasi.query-output-sequence.v1";
const SNAPSHOT: &str = "drasi.query-snapshot.v1";
const PROGRESS_ONLY: &str = "drasi.query-progress-only.v1";
const GENERATION: &str = "drasi.query-generation.v1";
const QUERY_CORE_RETURN_NS: &str = "drasi.query-core-return-ns.v1";
const QUERY_SEND_NS: &str = "drasi.query-send-ns.v1";
const PROJECTION_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum QueryCodecError {
    #[error(transparent)]
    Contract(#[from] ContractError),
    #[error("invalid query projection context: {0}")]
    Encoding(#[from] Box<bincode::ErrorKind>),
    #[error("invalid query metadata: {0}")]
    Metadata(#[from] serde_json::Error),
    #[error("query boundary conversion failed: {0}")]
    Boundary(#[source] anyhow::Error),
    #[error("query update/delete requires its before image")]
    MissingBefore,
    #[error("query row or metadata is incompatible with its envelope")]
    InvalidRow,
    #[error("query output time must not precede the Unix epoch")]
    InvalidEventTime,
    #[error(transparent)]
    Node(#[from] ResultNodeError),
    #[error(transparent)]
    Graph(Box<GraphCodecError>),
}

impl From<GraphCodecError> for QueryCodecError {
    fn from(error: GraphCodecError) -> Self {
        Self::Graph(Box::new(error))
    }
}

/// The input that caused query evaluation, without conflating data namespaces
/// or generic producer streams with source component identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryInputOrigin {
    Source(ComponentId),
    Stream(StreamId),
    Scheduled(drasi_core_types::models::ElementReference),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryOutputMetadata {
    pub query_id: ComponentId,
    pub input_origin: Option<QueryInputOrigin>,
    pub timestamp: DateTime<Utc>,
    pub metadata: HashMap<String, serde_json::Value>,
    pub profiling: Option<ProfilingMetadata>,
}

/// Query-facing row classification. It is envelope context, never node data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryRowKind {
    Row,
    Aggregation {
        grouping_keys: Vec<String>,
        default_before: bool,
        default_after: bool,
    },
}

/// A result node read back without any query-specific wire fields.
///
/// `dataset`/`label` come from the node itself (or the supplied scope), and
/// `identity` is the opaque row key. `signature` is present only when the key is
/// exactly an evaluator row signature. The query ID is not recoverable from a
/// record; it belongs to the scoped envelope metadata.
#[derive(Debug, Clone)]
pub struct DecodedQueryRow {
    pub dataset: String,
    pub label: String,
    pub identity: Bytes,
    pub signature: Option<u64>,
    pub values: QueryVariables,
}

/// The current query projection carried by an envelope: the output scope and one
/// index-aligned [`ResultOperationMetadata`] per change operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryProjection {
    projector: ResultNodeProjector,
    operations: Vec<ResultOperationMetadata>,
}

impl QueryProjection {
    pub fn projector(&self) -> &ResultNodeProjector {
        &self.projector
    }

    /// `operations()[i]` describes `envelope.changes().operations()[i]`.
    pub fn operations(&self) -> &[ResultOperationMetadata] {
        &self.operations
    }
}

// `ProjectionContext` starts with `ProjectionScope`, so the scope can be read as
// a prefix without decoding every operation.
#[derive(Serialize, Deserialize)]
struct ProjectionScope {
    version: u32,
    change_set_namespace: String,
    change_set_value: Vec<u8>,
    query_id: ComponentId,
}

#[derive(Serialize, Deserialize)]
struct ProjectionOperation {
    ordinal: u64,
    row_identity: Vec<u8>,
    kind: QueryRowKind,
}

#[derive(Serialize, Deserialize)]
struct ProjectionContext {
    scope: ProjectionScope,
    dataset: String,
    label: String,
    operations: Vec<ProjectionOperation>,
}

fn encode_context(context: &ProjectionContext) -> Result<Vec<u8>, Box<bincode::ErrorKind>> {
    bincode::options().with_fixint_encoding().serialize(context)
}

fn decode_context(bytes: &[u8]) -> Result<ProjectionContext, Box<bincode::ErrorKind>> {
    bincode::options()
        .with_fixint_encoding()
        .with_limit(bytes.len() as u64)
        .reject_trailing_bytes()
        .deserialize(bytes)
}

fn decode_scope(bytes: &[u8]) -> Result<ProjectionScope, Box<bincode::ErrorKind>> {
    bincode::options()
        .with_fixint_encoding()
        .with_limit(bytes.len() as u64)
        .allow_trailing_bytes()
        .deserialize(bytes)
}

struct RecoveryPayload {
    operations: Vec<ChangeOperation>,
    metadata: Vec<ResultOperationMetadata>,
    marker: &'static str,
}

pub struct QueryChangeCodec;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static SNAPSHOT_ROW_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl QueryChangeCodec {
    /// Returns the query output schema: the ordinary graph-change schema.
    pub fn schema() -> Arc<Schema> {
        GraphChangeCodec::schema()
    }

    /// Applies full-image result operations produced by this codec or
    /// `ResultNodeProjector` to the canonical current rows.
    pub fn apply_result_operations(
        rows: &mut im::HashMap<RecordId, Record>,
        operations: &[ChangeOperation],
    ) {
        for operation in operations {
            match operation {
                ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                    rows.insert(after.identity().clone(), after.clone());
                }
                ChangeOperation::Deleted { identity, .. } => {
                    rows.remove(identity.identity());
                }
            }
        }
    }

    /// Returns the canonical live-row storage mutations for this output's own scope.
    pub fn live_row_mutations<'a>(
        projector: &ResultNodeProjector,
        output: &'a ChangeEnvelope,
    ) -> Result<Vec<RowMutation<'a>>, IndexError> {
        let projection = Self::projection(output).map_err(IndexError::other)?;
        if projection.projector() != projector {
            return Err(IndexError::CorruptedData);
        }
        output
            .changes()
            .operations()
            .iter()
            .zip(projection.operations())
            .map(|(operation, metadata)| {
                let row_signature =
                    Self::row_signature(&metadata.row_identity).ok_or(IndexError::CorruptedData)?;
                let data = match operation {
                    ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. } => Some(after.payload().as_ref()),
                    ChangeOperation::Deleted { .. } => None,
                };
                Ok(RowMutation {
                    row_signature,
                    data,
                })
            })
            .collect()
    }

    /// Restores a stored payload and verifies its signature, dataset and label.
    pub fn restore_live_row(
        projector: &ResultNodeProjector,
        signature: u64,
        payload: Bytes,
    ) -> Result<Record, QueryCodecError> {
        let reference =
            GraphChangeCodec::element_reference(&projector.reference(&signature.to_be_bytes())?)?;
        let row = Record::try_new(
            &Self::schema(),
            reference.identity().clone(),
            crate::RecordImage::Full,
            payload,
        )?;
        if Self::decode_row_in(projector, &row)?.signature != Some(signature) {
            return Err(QueryCodecError::InvalidRow);
        }
        Ok(row)
    }

    /// Returns whether the newest projection annotation was written for this envelope's
    /// own change set and agrees with its operations. A schema alone, an
    /// inherited annotation, or a malformed annotation is not a query output.
    pub fn is_query_output(envelope: &ChangeEnvelope) -> bool {
        Self::projection(envelope).is_ok()
    }

    /// Returns the current query projection, or an error if the envelope is not a current
    /// valid query output.
    pub fn projection(envelope: &ChangeEnvelope) -> Result<QueryProjection, QueryCodecError> {
        if !Self::is_current(envelope)? {
            return Err(QueryCodecError::InvalidRow);
        }
        let bytes = Self::newest_projection(envelope)?.ok_or(QueryCodecError::InvalidRow)?;
        let context = decode_context(&bytes)?;
        let projector =
            ResultNodeProjector::try_new(&context.dataset, Some(context.label.as_str()))?;
        let operations = envelope.changes().operations();
        if context.operations.len() != operations.len() {
            return Err(QueryCodecError::InvalidRow);
        }
        let mut metadata = Vec::with_capacity(operations.len());
        for (operation, expected) in operations.iter().zip(context.operations) {
            let reference = projector.reference(&expected.row_identity)?;
            if expected.ordinal != operation.ordinal()
                || GraphChangeCodec::element_reference(&reference)?.identity()
                    != operation.identity()
            {
                return Err(QueryCodecError::InvalidRow);
            }
            metadata.push(ResultOperationMetadata {
                ordinal: expected.ordinal,
                row_identity: Bytes::from(expected.row_identity),
                kind: expected.kind,
            });
        }
        Ok(QueryProjection {
            projector,
            operations: metadata,
        })
    }

    fn newest_projection(envelope: &ChangeEnvelope) -> Result<Option<Arc<[u8]>>, QueryCodecError> {
        match envelope
            .annotations()
            .entries()
            .find(|entry| entry.key() == QUERY_PROJECTION)
        {
            None => Ok(None),
            Some(entry) => match entry.value() {
                ContextValue::Bytes(bytes) => Ok(Some(bytes)),
                _ => Err(QueryCodecError::InvalidRow),
            },
        }
    }

    /// `Ok(false)` for an absent or inherited projection (a different logical
    /// change set); an error for a malformed or unknown-version one.
    fn is_current(envelope: &ChangeEnvelope) -> Result<bool, QueryCodecError> {
        let Some(bytes) = Self::newest_projection(envelope)? else {
            return Ok(false);
        };
        let scope = decode_scope(&bytes)?;
        if scope.version != PROJECTION_VERSION {
            return Err(QueryCodecError::InvalidRow);
        }
        let id = envelope.changes().id();
        Ok(
            envelope.changes().schema() == GraphChangeCodec::schema().descriptor()
                && scope.change_set_namespace == id.namespace()
                && scope.change_set_value.as_slice() == &id.value()[..],
        )
    }

    /// Annotations contributed for the current output, newest first. Everything
    /// older than the current projection annotation is inherited.
    fn current_entries(envelope: &ChangeEnvelope) -> Result<Vec<ContextEntry>, QueryCodecError> {
        if !Self::is_current(envelope)? {
            return Err(QueryCodecError::InvalidRow);
        }
        Ok(envelope
            .annotations()
            .entries()
            .take_while(|entry| entry.key() != QUERY_PROJECTION)
            .collect())
    }

    fn current_query_component(envelope: &ChangeEnvelope) -> Result<ComponentId, QueryCodecError> {
        Self::current_entries(envelope)?
            .into_iter()
            .find(|entry| entry.key() == QUERY_METADATA)
            .map(|entry| entry.contributor().to_owned())
            .ok_or(QueryCodecError::InvalidRow)
    }

    fn projection_entry(
        component: &ComponentId,
        id: &ChangeSetId,
        query_id: &ComponentId,
        projector: &ResultNodeProjector,
        operations: &[ResultOperationMetadata],
    ) -> Result<ContextEntry, QueryCodecError> {
        let context = ProjectionContext {
            scope: ProjectionScope {
                version: PROJECTION_VERSION,
                change_set_namespace: id.namespace().to_owned(),
                change_set_value: id.value().to_vec(),
                query_id: query_id.to_owned(),
            },
            dataset: projector.dataset().to_owned(),
            label: projector.label().to_owned(),
            operations: operations
                .iter()
                .map(|operation| ProjectionOperation {
                    ordinal: operation.ordinal,
                    row_identity: operation.row_identity.to_vec(),
                    kind: operation.kind.clone(),
                })
                .collect(),
        };
        Ok(ContextEntry::try_new(
            component.clone(),
            QUERY_PROJECTION,
            ContextValue::Bytes(Arc::from(encode_context(&context)?)),
        )?)
    }

    pub fn query_generation(envelope: &ChangeEnvelope) -> Result<u64, QueryCodecError> {
        let entries = Self::current_entries(envelope)?;
        match entries.iter().find(|entry| entry.key() == GENERATION) {
            Some(entry) => match entry.value() {
                ContextValue::Unsigned(generation) => Ok(generation),
                _ => Err(QueryCodecError::InvalidRow),
            },
            None => Ok(0),
        }
    }

    pub fn set_generation(
        envelope: &mut ChangeEnvelope,
        component: &ComponentId,
        generation: u64,
    ) -> Result<(), QueryCodecError> {
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            GENERATION,
            ContextValue::Unsigned(generation),
        )?)?;
        Ok(())
    }

    fn current_marker(envelope: &ChangeEnvelope, marker: &str) -> bool {
        Self::current_entries(envelope).is_ok_and(|entries| {
            entries
                .iter()
                .find(|entry| entry.key() == marker)
                .is_some_and(|entry| entry.value() == ContextValue::Bool(true))
        })
    }

    pub fn is_snapshot(envelope: &ChangeEnvelope) -> bool {
        Self::current_marker(envelope, SNAPSHOT)
    }

    /// Returns whether an envelope carries the explicit progress-only marker.
    ///
    /// Recovery subscribers must also validate the empty change set and their
    /// recovery-decision authorization before checkpointing it.
    pub fn is_progress_only(envelope: &ChangeEnvelope) -> bool {
        Self::current_marker(envelope, PROGRESS_ONLY)
    }

    /// Describes an explicit recovery skip without pretending to replace rows.
    /// This is not a handled checkpoint until a recovery-aware reaction accepts it.
    /// The explicit output scope is required even though no rows are carried.
    pub fn progress_envelope(
        projector: &ResultNodeProjector,
        query_id: &ComponentId,
        query_sequence: u64,
        generation: u64,
        component: &ComponentId,
        system: SystemMetadata,
    ) -> Result<ChangeEnvelope, QueryCodecError> {
        Self::recovery_envelope(
            projector,
            query_id,
            query_sequence,
            generation,
            component,
            system,
            RecoveryPayload {
                operations: Vec::new(),
                metadata: Vec::new(),
                marker: PROGRESS_ONLY,
            },
        )
    }

    /// Returns a replace-all snapshot of ordinary graph node records for an explicit output
    /// scope. The scope is never inferred from the first row, so an empty
    /// snapshot is fully scoped. Every row must be a full result node of this
    /// scope, keyed by its own identity.
    pub fn snapshot_envelope(
        projector: &ResultNodeProjector,
        query_id: &ComponentId,
        snapshot: &crate::QueryResultSnapshot,
        component: &ComponentId,
        system: SystemMetadata,
    ) -> Result<ChangeEnvelope, QueryCodecError> {
        if projector != &snapshot.projector {
            return Err(QueryCodecError::InvalidRow);
        }
        let mut rows = Vec::with_capacity(snapshot.rows.len());
        for (identity, record) in &snapshot.rows {
            if identity != record.identity() {
                return Err(QueryCodecError::InvalidRow);
            }
            rows.push(record.clone());
        }
        rows.sort_by(|left, right| {
            (left.identity().namespace(), left.identity().value())
                .cmp(&(right.identity().namespace(), right.identity().value()))
        });
        let mut operations = Vec::with_capacity(rows.len());
        let mut metadata = Vec::with_capacity(rows.len());
        for (ordinal, after) in rows.into_iter().enumerate() {
            let ordinal = ordinal as u64;
            let (row_identity, _) = projector.decode_row(&after)?;
            metadata.push(ResultOperationMetadata {
                ordinal,
                row_identity,
                kind: QueryRowKind::Row,
            });
            operations.push(ChangeOperation::Added { ordinal, after });
        }
        Self::recovery_envelope(
            projector,
            query_id,
            snapshot.as_of_sequence,
            snapshot.generation,
            component,
            system,
            RecoveryPayload {
                operations,
                metadata,
                marker: SNAPSHOT,
            },
        )
    }

    fn recovery_envelope(
        projector: &ResultNodeProjector,
        query_id: &ComponentId,
        query_sequence: u64,
        generation: u64,
        component: &ComponentId,
        system: SystemMetadata,
        payload: RecoveryPayload,
    ) -> Result<ChangeEnvelope, QueryCodecError> {
        let system = system.with_ordering(ChangeOrdering::ProducerSequence);
        let changes = ChangeSet::try_new(
            ChangeSetId::try_new(
                system.stream().as_str(),
                Bytes::copy_from_slice(&system.sequence().to_be_bytes()),
            )?,
            GraphChangeCodec::schema().descriptor().clone(),
            payload.operations,
        )?;
        let projection = Self::projection_entry(
            component,
            changes.id(),
            query_id,
            projector,
            &payload.metadata,
        )?;
        let id = crate::emission_id(system.stream(), system.sequence())?;
        let mut envelope = ChangeEnvelope::new(id, changes, system);
        let metadata = QueryOutputMetadata {
            query_id: query_id.to_owned(),
            input_origin: None,
            timestamp: Utc::now(),
            metadata: HashMap::new(),
            profiling: None,
        };
        envelope.append_annotation(projection)?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            QUERY_METADATA,
            ContextValue::Bytes(Arc::from(serde_json::to_vec(&metadata)?)),
        )?)?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            QUERY_SEQUENCE,
            ContextValue::Unsigned(query_sequence),
        )?)?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            payload.marker,
            ContextValue::Bool(true),
        )?)?;
        Self::set_generation(&mut envelope, component, generation)?;
        Ok(envelope)
    }

    /// Returns the query's own output sequence. It is explicit in every current output;
    /// there is no fallback to the producer's transport sequence.
    pub fn query_sequence(envelope: &ChangeEnvelope) -> Result<u64, QueryCodecError> {
        let entries = Self::current_entries(envelope)?;
        match entries.iter().find(|entry| entry.key() == QUERY_SEQUENCE) {
            Some(entry) => match entry.value() {
                ContextValue::Unsigned(sequence) => Ok(sequence),
                _ => Err(QueryCodecError::InvalidRow),
            },
            None => Err(QueryCodecError::InvalidRow),
        }
    }

    /// Returns the positive output sequence contributed by this query's own component.
    pub fn output_sequence(envelope: &ChangeEnvelope) -> Result<u64, QueryCodecError> {
        Self::metadata(envelope)?;
        let query = Self::current_query_component(envelope)?;
        let entries = Self::current_entries(envelope)?;
        let entry = entries
            .iter()
            .find(|entry| entry.key() == QUERY_SEQUENCE)
            .ok_or(QueryCodecError::InvalidRow)?;
        match entry.value() {
            ContextValue::Unsigned(sequence) if sequence > 0 && entry.contributor() == &query => {
                Ok(sequence)
            }
            _ => Err(QueryCodecError::InvalidRow),
        }
    }

    /// Encodes one full result node for an explicit output scope.
    /// `effective_from` is business time in milliseconds, not an output sequence.
    pub fn encode_row(
        projector: &ResultNodeProjector,
        signature: u64,
        variables: &QueryVariables,
        effective_from: u64,
    ) -> Result<Record, QueryCodecError> {
        Ok(projector.record(
            &ResultNodeProjector::signature_identity(signature),
            variables,
            effective_from,
        )?)
    }

    /// Reads a result node using its own dataset and label. The record carries no
    /// query ID, row kind or signature field; `signature` is derived from an
    /// eight-byte opaque identity. Use [`Self::decode_row_in`] to also require a
    /// particular output scope.
    pub fn decode_row(record: &Record) -> Result<DecodedQueryRow, QueryCodecError> {
        crate::data::validate_schema(GraphChangeCodec::schema().descriptor(), record.schema())?;
        let ElementImage::Node { metadata, .. } = GraphChangeCodec::decode_element(record)? else {
            return Err(QueryCodecError::InvalidRow);
        };
        let [label] = &*metadata.labels else {
            return Err(QueryCodecError::InvalidRow);
        };
        let projector =
            ResultNodeProjector::try_new(&metadata.reference.namespace, Some(&**label))?;
        Self::decode_row_in(&projector, record)
    }

    /// Reads a result node and requires that it belongs to `projector`'s dataset
    /// and label.
    pub fn decode_row_in(
        projector: &ResultNodeProjector,
        record: &Record,
    ) -> Result<DecodedQueryRow, QueryCodecError> {
        crate::data::validate_schema(GraphChangeCodec::schema().descriptor(), record.schema())?;
        let (identity, values) = projector.decode_row(record)?;
        Ok(DecodedQueryRow {
            dataset: projector.dataset().to_owned(),
            label: projector.label().to_owned(),
            signature: Self::row_signature(&identity),
            identity,
            values,
        })
    }

    /// Returns the evaluator row signature an opaque row identity was derived from.
    pub fn row_signature(identity: &[u8]) -> Option<u64> {
        <[u8; 8]>::try_from(identity).ok().map(u64::from_be_bytes)
    }

    /// Projects typed row values to the established query JSON representation,
    /// without constructing a `QueryResult` or a source/reaction adapter.
    pub fn row_values_to_json(values: &QueryVariables) -> serde_json::Value {
        typed_change::query_variables_to_json(values)
    }

    fn decode_snapshot_row(
        projector: &ResultNodeProjector,
        record: &Record,
    ) -> Result<DecodedQueryRow, QueryCodecError> {
        let row = Self::decode_row_in(projector, record)?;
        if row.signature.is_none() {
            return Err(QueryCodecError::InvalidRow);
        }
        Ok(row)
    }

    // INVARIANT: immutable snapshot row passed preflight decoding; preflight decoding requires
    // a row signature
    #[allow(clippy::expect_used)]
    /// Validates immutable encoded rows, then returns an infallible iterator of
    /// their JSON projections.
    ///
    /// Validation uses one decoded row at a time; JSON projection remains
    /// demand-driven, including for capped subscribers. This scans all encoded
    /// rows before exposing the iterator. It retains those same immutable
    /// records and an owned scope, so repeating the deterministic decoder
    /// cannot introduce a new input error.
    ///
    /// # Errors
    ///
    /// Returns a [`QueryCodecError`] for a row that does not decode or has no
    /// row signature.
    ///
    /// # Panics
    ///
    /// The iterator panics if a row that passed validation fails to decode
    /// again, an invariant violation that must not become EOF or an omitted
    /// row.
    pub fn snapshot_json_rows(
        projector: &ResultNodeProjector,
        rows: im::HashMap<RecordId, Record>,
    ) -> Result<impl Iterator<Item = (u64, serde_json::Value)> + Send + 'static, QueryCodecError>
    {
        for (identity, record) in &rows {
            if identity != record.identity() {
                return Err(QueryCodecError::InvalidRow);
            }
            Self::decode_snapshot_row(projector, record)?;
        }
        let projector = projector.clone();
        Ok(rows.into_iter().map(move |(_, record)| {
            // The entire immutable snapshot was checked above. This is the
            // same deterministic decoder over the same records, not a deferred
            // fallible fetch that could silently truncate the public stream.
            let row = Self::decode_snapshot_row(&projector, &record)
                .expect("immutable snapshot row passed preflight decoding");
            #[cfg(any(test, feature = "test-support"))]
            SNAPSHOT_ROW_PROJECTIONS.with(|count| count.set(count.get() + 1));
            (
                row.signature
                    .expect("preflight decoding requires a row signature"),
                typed_change::query_variables_to_json(&row.values),
            )
        }))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn snapshot_row_projections() -> usize {
        SNAPSHOT_ROW_PROJECTIONS.with(std::cell::Cell::get)
    }

    /// Returns the metadata of the current output. Annotations inherited from an upstream
    /// output are never returned; an envelope that is not a current query output
    /// is an error.
    pub fn metadata(envelope: &ChangeEnvelope) -> Result<QueryOutputMetadata, QueryCodecError> {
        let projection = Self::newest_projection(envelope)?.ok_or(QueryCodecError::InvalidRow)?;
        let scope = decode_scope(&projection)?;
        let mut core_return_ns = None;
        let mut send_ns = None;
        for entry in Self::current_entries(envelope)? {
            match entry.key() {
                QUERY_CORE_RETURN_NS | QUERY_SEND_NS => {
                    let ContextValue::Unsigned(timestamp) = entry.value() else {
                        return Err(QueryCodecError::InvalidRow);
                    };
                    let latest = if entry.key() == QUERY_CORE_RETURN_NS {
                        &mut core_return_ns
                    } else {
                        &mut send_ns
                    };
                    latest.get_or_insert(timestamp);
                }
                QUERY_METADATA => {
                    let ContextValue::Bytes(bytes) = entry.value() else {
                        return Err(QueryCodecError::InvalidRow);
                    };
                    let mut metadata: QueryOutputMetadata = serde_json::from_slice(&bytes)?;
                    if metadata.query_id != scope.query_id {
                        return Err(QueryCodecError::InvalidRow);
                    }
                    if core_return_ns.is_some() || send_ns.is_some() {
                        let profiling = metadata
                            .profiling
                            .get_or_insert_with(ProfilingMetadata::default);
                        if let Some(timestamp) = core_return_ns {
                            profiling.query_core_return_ns = Some(timestamp);
                        }
                        if let Some(timestamp) = send_ns {
                            profiling.query_send_ns = Some(timestamp);
                        }
                    }
                    return Ok(metadata);
                }
                _ => {}
            }
        }
        Err(QueryCodecError::InvalidRow)
    }

    pub fn append_post_commit_profiling(
        envelope: &mut ChangeEnvelope,
        component: &ComponentId,
        core_return_ns: u64,
        send_ns: u64,
    ) -> Result<(), QueryCodecError> {
        for (key, timestamp) in [
            (QUERY_CORE_RETURN_NS, core_return_ns),
            (QUERY_SEND_NS, send_ns),
        ] {
            envelope.append_annotation(ContextEntry::try_new(
                component.clone(),
                key,
                ContextValue::Unsigned(timestamp),
            )?)?;
        }
        Ok(())
    }

    pub fn without_post_commit_profiling(
        envelope: &ChangeEnvelope,
    ) -> Result<ChangeEnvelope, QueryCodecError> {
        Self::metadata(envelope)?;
        let query = Self::current_query_component(envelope)?;
        let mut current = true;
        let mut entries: Vec<_> = envelope
            .annotations()
            .entries()
            .filter(|entry| {
                if entry.key() == QUERY_METADATA {
                    current = false;
                }
                !(current
                    && entry.contributor() == &query
                    && matches!(entry.key(), QUERY_CORE_RETURN_NS | QUERY_SEND_NS))
            })
            .collect();
        entries.reverse();
        Ok(ChangeEnvelope::restore(
            envelope.id().clone(),
            envelope.changes().clone(),
            envelope.system().as_ref().clone(),
            envelope.lineage().cloned(),
            envelope.context_identity(),
            entries,
        )?)
    }

    /// Publishes an evaluator result as ordinary graph changes. An evaluation with
    /// only `Noop` results publishes nothing.
    ///
    /// Records are full result nodes for `projector`'s output scope, with
    /// operation ordinals, full before images and aggregation flags preserved
    /// (flags only in the scoped projection context). Every image's effective
    /// time is the envelope event time (or its supplied production time when
    /// no event time exists), never an output sequence.
    pub fn encode_evaluation(
        input: Option<&ChangeEnvelope>,
        component: &ComponentId,
        system: SystemMetadata,
        projector: &ResultNodeProjector,
        results: &[QueryPartEvaluationContext],
        metadata: QueryOutputMetadata,
    ) -> Result<Option<ChangeEnvelope>, QueryCodecError> {
        let event_time = system.timestamp().unwrap_or(metadata.timestamp);
        let system = system
            .with_timestamp(event_time)
            .with_ordering(ChangeOrdering::ProducerSequence);
        let effective_from = u64::try_from(event_time.timestamp_millis())
            .map_err(|_| QueryCodecError::InvalidEventTime)?;
        let projection = projector.project_evaluation(results, effective_from)?;
        if projection.is_empty() {
            return Ok(None);
        }
        let (operations, operation_metadata) = projection.into_parts();
        let sequence = system.sequence();
        let id = crate::emission_id(system.stream(), sequence)?;
        let changes = ChangeSet::try_new(
            ChangeSetId::try_new(
                system.stream().as_str(),
                Bytes::copy_from_slice(&sequence.to_be_bytes()),
            )?,
            GraphChangeCodec::schema().descriptor().clone(),
            operations,
        )?;
        let projection_entry = Self::projection_entry(
            component,
            changes.id(),
            &metadata.query_id,
            projector,
            &operation_metadata,
        )?;
        let mut envelope = match input {
            Some(input) => input.derive(id, changes, system),
            None => ChangeEnvelope::new(id, changes, system),
        };
        envelope.append_annotation(projection_entry)?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            QUERY_SEQUENCE,
            ContextValue::Unsigned(sequence),
        )?)?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            SNAPSHOT,
            ContextValue::Bool(false),
        )?)?;
        envelope.append_annotation(ContextEntry::try_new(
            component.clone(),
            QUERY_METADATA,
            ContextValue::Bytes(Arc::from(serde_json::to_vec(&metadata)?)),
        )?)?;
        Ok(Some(envelope))
    }

    /// Reconstructs evaluator results from a current query output using its scoped
    /// projection context. This is a query-facing capability, not a wire format.
    pub fn decode_evaluation(
        envelope: &ChangeEnvelope,
    ) -> Result<Vec<QueryPartEvaluationContext>, QueryCodecError> {
        let projection = Self::projection(envelope)?;
        let projector = projection.projector();
        envelope
            .changes()
            .operations()
            .iter()
            .zip(projection.operations())
            .map(
                |(operation, meta)| -> Result<QueryPartEvaluationContext, QueryCodecError> {
                    let row_signature = Self::row_signature(&meta.row_identity)
                        .ok_or(QueryCodecError::InvalidRow)?;
                    let row = |record: &Record| -> Result<QueryVariables, QueryCodecError> {
                        let (identity, values) = projector.decode_row(record)?;
                        if identity != meta.row_identity {
                            return Err(QueryCodecError::InvalidRow);
                        }
                        Ok(values)
                    };
                    Ok(match operation {
                        ChangeOperation::Added { after, .. } => {
                            if meta.kind != QueryRowKind::Row {
                                return Err(QueryCodecError::InvalidRow);
                            }
                            QueryPartEvaluationContext::Adding {
                                after: row(after)?,
                                row_signature,
                            }
                        }
                        ChangeOperation::Updated {
                            before,
                            after,
                            semantics: UpdateSemantics::Replace,
                            ..
                        } => {
                            let after = row(after)?;
                            let before = before.as_ref().map(row).transpose()?;
                            match &meta.kind {
                                QueryRowKind::Row => QueryPartEvaluationContext::Updating {
                                    before: before.ok_or(QueryCodecError::MissingBefore)?,
                                    after,
                                    row_signature,
                                },
                                QueryRowKind::Aggregation {
                                    grouping_keys,
                                    default_before,
                                    default_after,
                                } => QueryPartEvaluationContext::Aggregation {
                                    before,
                                    after,
                                    grouping_keys: grouping_keys.clone(),
                                    default_before: *default_before,
                                    default_after: *default_after,
                                    row_signature,
                                },
                            }
                        }
                        ChangeOperation::Deleted {
                            identity, before, ..
                        } => {
                            if meta.kind != QueryRowKind::Row {
                                return Err(QueryCodecError::InvalidRow);
                            }
                            let before = before.as_ref().ok_or(QueryCodecError::MissingBefore)?;
                            if before.reference() != identity {
                                return Err(QueryCodecError::InvalidRow);
                            }
                            QueryPartEvaluationContext::Removing {
                                before: row(before)?,
                                row_signature,
                            }
                        }
                        _ => return Err(QueryCodecError::InvalidRow),
                    })
                },
            )
            .collect()
    }

    /// Projects public result metadata without storing duplicate fields in
    /// envelopes. Shared by the query result APIs and network serializers.
    pub fn result_metadata(
        envelope: &ChangeEnvelope,
    ) -> Result<QueryOutputMetadata, QueryCodecError> {
        let mut metadata = Self::metadata(envelope)?;
        if let Some(origin) = &metadata.input_origin {
            metadata
                .metadata
                .entry("input_origin".into())
                .or_insert_with(|| serde_json::json!(origin));
        }
        metadata
            .metadata
            .entry("processed_by".into())
            .or_insert_with(|| serde_json::json!("drasi-core"));
        metadata
            .metadata
            .entry("result_count".into())
            .or_insert_with(|| serde_json::json!(envelope.changes().operations().len()));
        Ok(metadata)
    }

    /// Projects results into the ordinary query-result boundary. This is a
    /// query-facing JSON capability, not a default wire representation.
    pub fn to_query_result(envelope: &ChangeEnvelope) -> Result<QueryResult, QueryCodecError> {
        let metadata = Self::result_metadata(envelope)?;
        let results = Self::decode_evaluation(envelope)?;
        let typed = typed_change::query_evaluation_to_envelope(
            &results,
            typed_change::QueryEnvelopeMetadata::new(
                metadata.query_id,
                metadata.input_origin,
                Self::query_sequence(envelope)?,
                metadata.timestamp,
                metadata.metadata,
                metadata.profiling,
            ),
        )
        .map_err(|error| QueryCodecError::Boundary(error.into()))?
        .ok_or(QueryCodecError::InvalidRow)?;
        typed_change::query_result_from_envelope(&typed)
            .map_err(|error| QueryCodecError::Boundary(error.into()))
    }
}

#[cfg(test)]
mod tests;
