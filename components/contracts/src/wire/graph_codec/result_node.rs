// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use bytes::Bytes;
use drasi_core_types::{
    data_value::{decode_variables, encode_variables, DataValueError},
    evaluation::context::{QueryPartEvaluationContext, QueryVariables},
    models::{ElementMetadata, ElementReference},
};

use super::result_change::{result_changes, ResultChange};
use crate::{
    ChangeOperation, ElementImage, GraphChangeCodec, GraphCodecError, QueryRowKind, Record,
    UpdateSemantics,
};

#[derive(Debug, thiserror::Error)]
pub enum ResultNodeError {
    #[error("invalid result dataset: {0}")]
    Configuration(&'static str),
    #[error("a result row requires a nonempty opaque identity")]
    EmptyIdentity,
    #[error("element does not belong to this result dataset or has an invalid row identity")]
    Identity,
    #[error("expected a result node with the configured label")]
    Image,
    #[error(transparent)]
    Value(#[from] DataValueError),
    #[error(transparent)]
    Graph(Box<GraphCodecError>),
}

impl From<GraphCodecError> for ResultNodeError {
    fn from(error: GraphCodecError) -> Self {
        Self::Graph(Box::new(error))
    }
}

/// Query-facing facts about one projected operation. Generic graph subscribers
/// never need this; the operation's records are complete without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultOperationMetadata {
    /// The result's position in the evaluator slice, including skipped `Noop`s.
    pub ordinal: u64,
    /// The opaque row key the node identity was derived from.
    pub row_identity: Bytes,
    pub kind: QueryRowKind,
}

/// Canonical operations plus an index-aligned, separate metadata side channel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResultProjection {
    operations: Vec<ChangeOperation>,
    metadata: Vec<ResultOperationMetadata>,
}

impl ResultProjection {
    pub fn operations(&self) -> &[ChangeOperation] {
        &self.operations
    }

    /// `metadata()[i]` describes `operations()[i]`.
    pub fn metadata(&self) -> &[ResultOperationMetadata] {
        &self.metadata
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn into_parts(self) -> (Vec<ChangeOperation>, Vec<ResultOperationMetadata>) {
        (self.operations, self.metadata)
    }
}

/// Stateless projection of named result values onto the standard graph contract.
///
/// The caller supplies the stable, output-scoped dataset identity and the row's
/// opaque identity. Neither identity is inferred from a returned column. This
/// helper owns no rows, output cursor, epoch, index or publication policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultNodeProjector {
    dataset: Arc<str>,
    label: Arc<str>,
}

impl ResultNodeProjector {
    pub fn try_new(dataset: &str, label: Option<&str>) -> Result<Self, ResultNodeError> {
        if dataset.is_empty() {
            return Err(ResultNodeError::Configuration("empty output identity"));
        }
        let label = label.unwrap_or("Result");
        if label.is_empty() {
            return Err(ResultNodeError::Configuration("empty result label"));
        }
        Ok(Self {
            dataset: Arc::from(dataset),
            label: Arc::from(label),
        })
    }

    pub fn dataset(&self) -> &str {
        &self.dataset
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the current opaque row key for an evaluator row signature.
    pub const fn signature_identity(row_signature: u64) -> [u8; 8] {
        row_signature.to_be_bytes()
    }

    pub fn reference(&self, identity: &[u8]) -> Result<ElementReference, ResultNodeError> {
        if identity.is_empty() {
            return Err(ResultNodeError::EmptyIdentity);
        }
        let key = identity
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Ok(ElementReference {
            namespace: self.dataset.clone(),
            element_id: Arc::from(key),
        })
    }

    pub fn row_identity(&self, reference: &ElementReference) -> Result<Bytes, ResultNodeError> {
        let key = reference.element_id.as_bytes();
        if reference.namespace != self.dataset || key.is_empty() || !key.len().is_multiple_of(2) {
            return Err(ResultNodeError::Identity);
        }
        let nibble = |byte| match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            _ => Err(ResultNodeError::Identity),
        };
        key.chunks_exact(2)
            .map(|pair| Ok((nibble(pair[0])? << 4) | nibble(pair[1])?))
            .collect::<Result<Vec<_>, _>>()
            .map(Bytes::from)
    }

    pub fn image(
        &self,
        identity: &[u8],
        values: &QueryVariables,
        effective_from: u64,
    ) -> Result<ElementImage, ResultNodeError> {
        Ok(ElementImage::Node {
            metadata: ElementMetadata {
                reference: self.reference(identity)?,
                labels: Arc::from([self.label.clone()]),
                effective_from,
            },
            properties: encode_variables(values)?,
        })
    }

    pub fn record(
        &self,
        identity: &[u8],
        values: &QueryVariables,
        effective_from: u64,
    ) -> Result<Record, ResultNodeError> {
        Ok(GraphChangeCodec::element_record(&self.image(
            identity,
            values,
            effective_from,
        )?)?)
    }

    /// Projects an ordered evaluator slice without a query-row envelope.
    ///
    /// Adding, Updating and Removing become add, full-replacement and delete
    /// operations with full before images. Aggregation keeps the existing
    /// query semantics: a full replacement whose before image is optional.
    /// `Noop` creates no operation and operations keep their original slice
    /// ordinals. Every image uses `effective_from`.
    pub fn project_evaluation(
        &self,
        results: &[QueryPartEvaluationContext],
        effective_from: u64,
    ) -> Result<ResultProjection, ResultNodeError> {
        let mut projection = ResultProjection::default();
        for change in result_changes(results) {
            let identity = Self::signature_identity(change.row_signature());
            let ordinal = change.ordinal() as u64;
            let operation = match change {
                ResultChange::Add { after, .. } => ChangeOperation::Added {
                    ordinal,
                    after: self.record(&identity, after, effective_from)?,
                },
                ResultChange::Update { before, after, .. } => ChangeOperation::Updated {
                    ordinal,
                    before: Some(self.record(&identity, before, effective_from)?),
                    after: self.record(&identity, after, effective_from)?,
                    semantics: UpdateSemantics::Replace,
                },
                ResultChange::Aggregate { before, after, .. } => ChangeOperation::Updated {
                    ordinal,
                    before: before
                        .map(|before| self.record(&identity, before, effective_from))
                        .transpose()?,
                    after: self.record(&identity, after, effective_from)?,
                    semantics: UpdateSemantics::Replace,
                },
                ResultChange::Remove { before, .. } => {
                    let before = self.record(&identity, before, effective_from)?;
                    ChangeOperation::Deleted {
                        ordinal,
                        identity: before.reference().clone(),
                        before: Some(before),
                    }
                }
            };
            projection.operations.push(operation);
            projection.metadata.push(ResultOperationMetadata {
                ordinal,
                row_identity: Bytes::copy_from_slice(&identity),
                kind: change.row_kind(),
            });
        }
        Ok(projection)
    }

    /// Decodes for a row-oriented reader; ordinary graph subscribers need only
    /// `GraphChangeCodec::decode_element`, with no query metadata or this helper.
    pub fn decode_row(&self, record: &Record) -> Result<(Bytes, QueryVariables), ResultNodeError> {
        let ElementImage::Node {
            metadata,
            properties,
        } = GraphChangeCodec::decode_element(record)?
        else {
            return Err(ResultNodeError::Image);
        };
        if metadata.labels.as_ref() != [self.label.clone()] {
            return Err(ResultNodeError::Image);
        }
        Ok((
            self.row_identity(&metadata.reference)?,
            decode_variables(properties)?,
        ))
    }
}

#[cfg(test)]
mod tests;
