// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{ChangeEnvelope, ComponentId, ContextEntry, ContextValue, StreamId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const PROGRESS: &str = "drasi.graph-producer-progress.v1";

/// The owner of a graph-change producer's logical output sequence.
///
/// A durable incarnation is persisted with its configuration, not recreated at
/// process startup. Transport emissions may replay the same logical sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphProducerIdentity {
    construction_scope: String,
    graph_id: String,
    component_id: ComponentId,
    stream: StreamId,
    incarnation: uuid::Uuid,
    persistent: bool,
}

impl GraphProducerIdentity {
    /// A new incarnation for a source whose position is lost on reconstruction.
    /// Persistent consumers must not treat this as a restart-stable stream.
    pub fn volatile(
        scope: String,
        graph_id: String,
        component_id: ComponentId,
        stream: StreamId,
    ) -> anyhow::Result<Self> {
        Self::new(scope, graph_id, component_id, stream, false)
    }

    pub fn new(
        scope: String,
        graph_id: String,
        component_id: ComponentId,
        stream: StreamId,
        persistent: bool,
    ) -> anyhow::Result<Self> {
        Self::for_epoch(
            scope,
            graph_id,
            component_id,
            stream,
            uuid::Uuid::new_v4(),
            persistent,
        )
    }

    /// Reconstruct the actual output epoch supplied by its state owner.
    pub fn for_epoch(
        scope: String,
        graph_id: String,
        component_id: ComponentId,
        stream: StreamId,
        incarnation: uuid::Uuid,
        persistent: bool,
    ) -> anyhow::Result<Self> {
        let identity = Self {
            construction_scope: scope,
            graph_id,
            component_id,
            stream,
            incarnation,
            persistent,
        };
        identity.validate()?;
        Ok(identity)
    }

    pub fn construction_scope(&self) -> &str {
        &self.construction_scope
    }
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }
    pub fn component_id(&self) -> &ComponentId {
        &self.component_id
    }
    pub fn stream(&self) -> &StreamId {
        &self.stream
    }
    pub fn incarnation(&self) -> uuid::Uuid {
        self.incarnation
    }
    pub fn persistent(&self) -> bool {
        self.persistent
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        crate::data::validate_identifier("producer construction scope", &self.construction_scope)?;
        crate::data::validate_identifier("producer graph", &self.graph_id)?;
        anyhow::ensure!(!self.incarnation.is_nil(), "nil graph producer incarnation");
        Ok(())
    }
}

/// Versioned graph-only progress, separate from raw source provenance and the
/// strictly increasing transport emission sequence. Does not change legacy FFI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphProducerProgress {
    version: u32,
    identity: GraphProducerIdentity,
    sequence: u64,
}

impl GraphProducerProgress {
    pub fn identity(&self) -> &GraphProducerIdentity {
        &self.identity
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Attach the immediate producer's logical position. This preserves its
    /// declared volatility and validates that it owns this output stream.
    pub fn annotate(
        envelope: &mut ChangeEnvelope,
        identity: &GraphProducerIdentity,
        sequence: u64,
    ) -> anyhow::Result<()> {
        identity.validate()?;
        anyhow::ensure!(
            sequence > 0 && identity.stream == *envelope.system().stream(),
            "invalid graph producer logical progress"
        );
        envelope.append_annotation(ContextEntry::try_new(
            identity.component_id.clone(),
            PROGRESS,
            ContextValue::Bytes(Arc::from(serde_json::to_vec(&Self {
                version: 1,
                identity: identity.clone(),
                sequence,
            })?)),
        )?)?;
        Ok(())
    }

    pub fn from_envelope(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        Self::read(envelope, false)
    }

    /// Query results retain input annotations as history. Only a marker for the
    /// current stream supersedes the query's own recovery identity.
    pub fn from_query_envelope(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        Self::read(envelope, true)
    }

    fn read(envelope: &ChangeEnvelope, allow_query_ancestor: bool) -> anyhow::Result<Option<Self>> {
        Self::read_scoped(envelope, allow_query_ancestor).map(|(progress, _)| progress)
    }

    pub fn read_scoped(
        envelope: &ChangeEnvelope,
        allow_query_ancestor: bool,
    ) -> anyhow::Result<(Option<Self>, bool)> {
        Self::read_at(
            envelope,
            envelope.system().stream(),
            envelope.lineage(),
            allow_query_ancestor,
        )
    }

    /// Read a producer boundary already selected from this envelope's lineage.
    /// The caller must separately validate the identity-preserving graph path.
    /// Later producer markers cannot be mistaken for this boundary's progress.
    pub fn read_boundary(
        envelope: &ChangeEnvelope,
        boundary: &Arc<crate::SystemMetadata>,
    ) -> anyhow::Result<(Option<Self>, bool)> {
        let mut system = envelope.system();
        let mut ancestor = envelope.lineage();
        while !Arc::ptr_eq(system, boundary) {
            let parent = ancestor
                .ok_or_else(|| anyhow::anyhow!("producer boundary is outside envelope lineage"))?;
            system = parent.system();
            ancestor = parent.parent();
        }
        Self::read_at(envelope, system.stream(), ancestor, false)
    }

    fn read_at(
        envelope: &ChangeEnvelope,
        stream: &StreamId,
        ancestor: Option<&Arc<crate::Lineage>>,
        allow_query_ancestor: bool,
    ) -> anyhow::Result<(Option<Self>, bool)> {
        let Some(progress) = Self::latest(envelope)? else {
            return Ok((None, false));
        };
        if progress.identity.stream != *stream
            && (allow_query_ancestor || has_ancestor_stream(ancestor, &progress.identity.stream))
        {
            return Ok((None, !progress.identity.persistent));
        }
        anyhow::ensure!(
            progress.identity.stream == *stream,
            "graph producer progress does not identify the immediate producer"
        );
        Ok((Some(progress), false))
    }

    /// The most recent producer progress marker, from any stream.
    fn latest(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        let Some(entry) = envelope
            .annotations()
            .entries()
            .find(|entry| entry.key() == PROGRESS)
        else {
            return Ok(None);
        };
        let ContextValue::Bytes(bytes) = entry.value() else {
            anyhow::bail!("graph producer progress is not bytes");
        };
        let progress: Self = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            progress.version == 1,
            "unsupported graph producer progress version"
        );
        progress.identity.validate()?;
        anyhow::ensure!(
            progress.sequence > 0 && &progress.identity.component_id == entry.contributor(),
            "graph producer progress does not identify the immediate producer"
        );
        Ok(Some(progress))
    }

    /// The progress `query` recorded on an ancestor stream, when it is the
    /// latest marker: a transformer that derives an output without stamping
    /// its own progress keeps its upstream query's marker as history, and that
    /// marker carries the query's actual output epoch.
    pub fn from_upstream_query(
        envelope: &ChangeEnvelope,
        query: &ComponentId,
    ) -> anyhow::Result<Option<Self>> {
        Ok(Self::latest(envelope)?.filter(|progress| {
            progress.identity.component_id == *query
                && progress.identity.stream != *envelope.system().stream()
                && has_ancestor_stream(envelope.lineage(), &progress.identity.stream)
        }))
    }
}

fn has_ancestor_stream(mut ancestor: Option<&Arc<crate::Lineage>>, stream: &StreamId) -> bool {
    while let Some(entry) = ancestor {
        if entry.system().stream() == stream {
            return true;
        }
        ancestor = entry.parent();
    }
    false
}

pub fn has_distinct_producer_lineage(envelope: &ChangeEnvelope) -> bool {
    let mut ancestor = envelope.lineage();
    while let Some(entry) = ancestor {
        if entry.system().stream() != envelope.system().stream() {
            return true;
        }
        ancestor = entry.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GraphChangeCodec, SystemMetadata};
    use drasi_core_types::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };

    fn producer(component: &str, stream: &str) -> GraphProducerIdentity {
        GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            ComponentId::try_new(component).unwrap(),
            StreamId::try_new(stream).unwrap(),
        )
        .unwrap()
    }

    fn output(producer: &GraphProducerIdentity) -> ChangeEnvelope {
        let mut envelope = GraphChangeCodec::encode_change(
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
            producer.stream().clone(),
            1,
            None,
        )
        .unwrap();
        GraphProducerProgress::annotate(&mut envelope, producer, 1).unwrap();
        envelope
    }

    fn derived(input: &ChangeEnvelope, stream: &str) -> ChangeEnvelope {
        let stream = StreamId::try_new(stream).unwrap();
        input.derive(
            crate::emission_id(&stream, 1).unwrap(),
            input.changes().clone(),
            SystemMetadata::new(stream, 1),
        )
    }

    #[test]
    fn upstream_query_progress_is_its_latest_ancestor_marker() {
        let query_id = "cb8af9d6-584e-5f22-aaec-5f4c14d3e5af";
        let query = producer(query_id, "query/out");
        let query_output = output(&query);
        let transformed = derived(&query_output, "transformer/out");
        let id = ComponentId::try_new(query_id).unwrap();

        let upstream = GraphProducerProgress::from_upstream_query(&transformed, &id).unwrap();
        assert_eq!(upstream.map(|progress| progress.identity), Some(query));
        // The query's own output is read through its current-stream marker.
        assert!(
            GraphProducerProgress::from_upstream_query(&query_output, &id)
                .unwrap()
                .is_none()
        );
        let other = ComponentId::try_new("0b5e5d55-0b44-5c1e-9c55-0d1b2a9f1c33").unwrap();
        assert!(
            GraphProducerProgress::from_upstream_query(&transformed, &other)
                .unwrap()
                .is_none()
        );
    }
}
