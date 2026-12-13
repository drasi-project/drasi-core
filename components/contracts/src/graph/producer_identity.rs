// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{ChangeEnvelope, ComponentId, ContextEntry, ContextValue, StreamId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const PROGRESS: &str = "drasi.graph-producer-progress.v1";
/// Version 2: the incarnation is the graph-assigned `u64`.
const PROGRESS_VERSION: u32 = 1;

/// The owner of a graph-change producer's logical output sequence.
///
/// The incarnation orders the producer's numberings: the graph assigns it, as
/// microseconds since the Unix epoch at which the numbering began, never
/// below one it assigned or recorded before for the same output
/// ([`next_incarnation`]). `(incarnation, sequence)` is one ordered position:
/// a higher incarnation starts a new numbering. A durable incarnation is
/// persisted with its configuration, not recreated at process startup.
/// Transport emissions may replay the same logical sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphProducerIdentity {
    construction_scope: String,
    graph_id: String,
    component_id: ComponentId,
    stream: StreamId,
    incarnation: u64,
    persistent: bool,
}

impl GraphProducerIdentity {
    /// Returns an identity whose numbering is lost on reconstruction.
    ///
    /// Persistent subscribers must not treat this as a restart-stable stream.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid scope or graph identifier or a zero
    /// incarnation.
    pub fn volatile(
        scope: String,
        graph_id: String,
        component_id: ComponentId,
        stream: StreamId,
        incarnation: u64,
    ) -> anyhow::Result<Self> {
        Self::new(scope, graph_id, component_id, stream, incarnation, false)
    }

    /// Returns the identity of the output numbering that began at
    /// `incarnation`, the value the graph assigned the output.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid scope or graph identifier or a zero
    /// incarnation.
    pub fn new(
        scope: String,
        graph_id: String,
        component_id: ComponentId,
        stream: StreamId,
        incarnation: u64,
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

    /// Returns the construction scope.
    pub fn construction_scope(&self) -> &str {
        &self.construction_scope
    }
    /// Returns the logical graph.
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }
    /// Returns the producing component.
    pub fn component_id(&self) -> &ComponentId {
        &self.component_id
    }
    /// Returns the output stream.
    pub fn stream(&self) -> &StreamId {
        &self.stream
    }
    /// Returns the incarnation: when this numbering began, in microseconds
    /// since the Unix epoch.
    pub fn incarnation(&self) -> u64 {
        self.incarnation
    }
    /// Returns whether the incarnation survives a restart.
    pub fn persistent(&self) -> bool {
        self.persistent
    }

    /// The same output's identity for the numbering that began at
    /// `incarnation`.
    ///
    /// # Errors
    ///
    /// Returns an error for a zero incarnation.
    pub fn with_incarnation(mut self, incarnation: u64) -> anyhow::Result<Self> {
        self.incarnation = incarnation;
        self.validate()?;
        Ok(self)
    }

    /// Whether `other` is a numbering of the same output: the same scope,
    /// graph, component and stream, whatever its incarnation.
    pub fn same_output(&self, other: &Self) -> bool {
        self.construction_scope == other.construction_scope
            && self.graph_id == other.graph_id
            && self.component_id == other.component_id
            && self.stream == other.stream
    }

    /// Checks the identifiers and incarnation.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid identifier or a zero incarnation.
    pub fn validate(&self) -> anyhow::Result<()> {
        crate::data::validate_identifier("producer construction scope", &self.construction_scope)?;
        crate::data::validate_identifier("producer graph", &self.graph_id)?;
        anyhow::ensure!(self.incarnation > 0, "zero graph producer incarnation");
        Ok(())
    }
}

/// The current time in microseconds since the Unix epoch, the clock
/// incarnations are taken from.
pub fn incarnation_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX)
        })
}

/// The incarnations the graph reserves for one component object: it assigns
/// the object the first and never assigns the rest, so the object may begin
/// further numberings (a reseeded volatile view, a reset) at the following
/// ones, in order, without choosing an incarnation itself.
pub const INCARNATION_BLOCK: u64 = 1024;

/// The incarnation of a numbering that begins `now` (microseconds since the
/// Unix epoch): `now`, or one above `floor` when the clock is not ahead of it.
/// `floor` is the highest incarnation recorded for the output: by the graph
/// in this process, by a persistent channel or by a subscriber.
pub fn next_incarnation(now: u64, floor: u64) -> u64 {
    now.max(floor.saturating_add(1))
}

/// Why an output position cannot be accepted from a live producer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PositionError {
    /// The producer began a numbering below the one already recorded from
    /// it: its clock went back.
    #[error(
        "producer incarnation {received} is below incarnation {recorded} already recorded from it: \
         the producer's clock went back"
    )]
    ClockRegression {
        /// The incarnation already recorded.
        recorded: u64,
        /// The incarnation received.
        received: u64,
    },
}

/// Orders a live producer's position `received` against the last position
/// `recorded` from it, both `(incarnation, sequence)`: `Ok(true)` when it is
/// new (above), `Ok(false)` when it is at or below in the same numbering (a
/// duplicate), and a clock regression when its incarnation is lower.
///
/// # Errors
///
/// [`PositionError::ClockRegression`] when `received` has a lower
/// incarnation than `recorded`.
pub fn live_position_is_new(
    recorded: Option<(u64, u64)>,
    received: (u64, u64),
) -> Result<bool, PositionError> {
    match recorded {
        None => Ok(true),
        Some(recorded) if received.0 < recorded.0 => Err(PositionError::ClockRegression {
            recorded: recorded.0,
            received: received.0,
        }),
        Some(recorded) => Ok(received > recorded),
    }
}

/// Versioned graph-only progress, separate from raw source provenance and the
/// strictly increasing transport emission sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphProducerProgress {
    version: u32,
    identity: GraphProducerIdentity,
    sequence: u64,
    /// The graph stamped it on an output its producer did not mark: it states
    /// the output's own numbering (its transport sequence) and incarnation,
    /// beside whatever progress the output already carries. A producer's own
    /// marker is its logical numbering and keys its subscribers' progress; a
    /// stamp is a fact the subscribers order that progress by.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stamped: bool,
}

impl GraphProducerProgress {
    /// Returns the producer identity.
    pub fn identity(&self) -> &GraphProducerIdentity {
        &self.identity
    }
    /// Returns the logical sequence.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    /// Returns the ordered position `(incarnation, sequence)`.
    pub fn position(&self) -> (u64, u64) {
        (self.identity.incarnation, self.sequence)
    }
    /// Returns whether the graph stamped this marker on an output its
    /// producer did not mark ([`Self::stamp`]).
    pub fn is_stamped(&self) -> bool {
        self.stamped
    }

    /// Attaches the immediate producer's logical position to an envelope.
    ///
    /// This preserves its declared volatility and validates that it owns this
    /// output stream.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid identity, a zero sequence, a stream
    /// other than the envelope's, or an invalid annotation.
    pub fn annotate(
        envelope: &mut ChangeEnvelope,
        identity: &GraphProducerIdentity,
        sequence: u64,
    ) -> anyhow::Result<()> {
        Self::attach(envelope, identity, sequence, false)
    }

    /// Attaches the graph's stamp of an output its producer did not mark:
    /// the output's own transport `sequence` in the numbering `identity`
    /// began. Subscribers keep the progress the output already carries (source
    /// positions, a relay path's origin, a query's recovery identity) and
    /// order it by this incarnation; the stamp's numbering promises no
    /// consecutive sequence to any one subscriber.
    ///
    /// # Errors
    ///
    /// As [`Self::annotate`].
    pub fn stamp(
        envelope: &mut ChangeEnvelope,
        identity: &GraphProducerIdentity,
        sequence: u64,
    ) -> anyhow::Result<()> {
        Self::attach(envelope, identity, sequence, true)
    }

    fn attach(
        envelope: &mut ChangeEnvelope,
        identity: &GraphProducerIdentity,
        sequence: u64,
        stamped: bool,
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
                version: PROGRESS_VERSION,
                identity: identity.clone(),
                sequence,
                stamped,
            })?)),
        )?)?;
        Ok(())
    }

    /// Reads the immediate producer's own progress marker of an envelope, if
    /// any; the graph's stamp is not one ([`Self::of_output`]).
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid marker or one that does not identify the
    /// immediate producer.
    pub fn from_envelope(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        Self::read(envelope, false)
    }

    /// Reads the recovery identity of a query result envelope. Query results retain
    /// input annotations as history. Only a marker for the current stream
    /// supersedes the query's own recovery identity.
    pub fn from_query_envelope(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        Self::read(envelope, true)
    }

    fn read(envelope: &ChangeEnvelope, allow_query_ancestor: bool) -> anyhow::Result<Option<Self>> {
        Self::read_scoped(envelope, allow_query_ancestor).map(|(progress, _)| progress)
    }

    /// Reads the immediate producer's progress marker, and whether the
    /// nearest upstream marker in the envelope's history is volatile.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid marker or one that does not identify the
    /// immediate producer.
    pub fn read_scoped(
        envelope: &ChangeEnvelope,
        allow_query_ancestor: bool,
    ) -> anyhow::Result<(Option<Self>, bool)> {
        Self::read_at(
            envelope,
            envelope.system().stream(),
            envelope.lineage(),
            &[],
            allow_query_ancestor,
        )
    }

    /// Reads a producer boundary already selected from this envelope's lineage.
    /// The caller must separately validate the identity-preserving graph path.
    /// The markers of the later producers, between the boundary and the
    /// envelope, are skipped: each output carries its own marker, and the
    /// boundary's stays in the history beneath them.
    pub fn read_boundary(
        envelope: &ChangeEnvelope,
        boundary: &Arc<crate::SystemMetadata>,
    ) -> anyhow::Result<(Option<Self>, bool)> {
        let mut system = envelope.system();
        let mut ancestor = envelope.lineage();
        let mut later = Vec::new();
        while !Arc::ptr_eq(system, boundary) {
            later.push(system.stream());
            let parent = ancestor
                .ok_or_else(|| anyhow::anyhow!("producer boundary is outside envelope lineage"))?;
            system = parent.system();
            ancestor = parent.parent();
        }
        later.retain(|stream| *stream != system.stream());
        Self::read_at(envelope, system.stream(), ancestor, &later, false)
    }

    fn read_at(
        envelope: &ChangeEnvelope,
        stream: &StreamId,
        ancestor: Option<&Arc<crate::Lineage>>,
        later: &[&StreamId],
        allow_query_ancestor: bool,
    ) -> anyhow::Result<(Option<Self>, bool)> {
        for progress in Self::markers(envelope) {
            let progress = progress?;
            if progress.stamped {
                continue;
            }
            if progress.identity.stream == *stream {
                return Ok((Some(progress), false));
            }
            if later.contains(&&progress.identity.stream) {
                continue;
            }
            if allow_query_ancestor || has_ancestor_stream(ancestor, &progress.identity.stream) {
                return Ok((None, !progress.identity.persistent));
            }
            anyhow::bail!("graph producer progress does not identify the immediate producer");
        }
        Ok((None, false))
    }

    /// Every producer progress marker of an envelope, the most recent first:
    /// its own output's (its producer's or the graph's stamp), then those of
    /// the outputs it derives from.
    pub fn history(envelope: &ChangeEnvelope) -> impl Iterator<Item = anyhow::Result<Self>> + '_ {
        Self::markers(envelope)
    }

    fn markers(envelope: &ChangeEnvelope) -> impl Iterator<Item = anyhow::Result<Self>> + '_ {
        envelope
            .annotations()
            .entries()
            .filter(|entry| entry.key() == PROGRESS)
            .map(|entry| {
                let ContextValue::Bytes(bytes) = entry.value() else {
                    anyhow::bail!("graph producer progress is not bytes");
                };
                let progress: Self = serde_json::from_slice(&bytes)?;
                anyhow::ensure!(
                    progress.version == PROGRESS_VERSION,
                    "unsupported graph producer progress version"
                );
                progress.identity.validate()?;
                anyhow::ensure!(
                    progress.sequence > 0 && &progress.identity.component_id == entry.contributor(),
                    "graph producer progress does not identify the immediate producer"
                );
                Ok(progress)
            })
    }

    /// Returns the marker of the envelope's own output, its producer's or the
    /// graph's stamp: every output carries one, whose incarnation and
    /// sequence are the output's position.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid marker.
    pub fn of_output(envelope: &ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        Self::of_stream(envelope, envelope.system().stream())
    }

    /// Returns the most recent marker, its producer's or the graph's stamp,
    /// of `stream` in the envelope's history: the output of the producer
    /// whose numbering a subscriber follows, for example the origin of a relay
    /// path.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid marker.
    pub fn of_stream(envelope: &ChangeEnvelope, stream: &StreamId) -> anyhow::Result<Option<Self>> {
        for progress in Self::markers(envelope) {
            let progress = progress?;
            if progress.identity.stream == *stream {
                return Ok(Some(progress));
            }
        }
        Ok(None)
    }

    /// Returns the progress `query` recorded on an ancestor stream: a
    /// continuous model that derives an output keeps its upstream query's marker
    /// as history beneath its own, and that marker carries the query's actual
    /// output epoch.
    pub fn from_upstream_query(
        envelope: &ChangeEnvelope,
        query: &ComponentId,
    ) -> anyhow::Result<Option<Self>> {
        for progress in Self::markers(envelope) {
            let progress = progress?;
            if progress.stamped {
                continue;
            }
            if progress.identity.component_id == *query {
                return Ok((progress.identity.stream != *envelope.system().stream()
                    && has_ancestor_stream(envelope.lineage(), &progress.identity.stream))
                .then_some(progress));
            }
        }
        Ok(None)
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

/// Returns whether the envelope's lineage includes another stream.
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
            1,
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
    fn a_numbering_begins_at_the_clock_or_above_the_floor() {
        for (now, floor, expected) in [
            (1_000, 0, 1_000),
            (1_000, 999, 1_000),
            // A clock at or behind the floor gives one above it.
            (1_000, 1_000, 1_001),
            (1_000, 5_000, 5_001),
            (0, u64::MAX, u64::MAX),
        ] {
            assert_eq!(next_incarnation(now, floor), expected, "{now} {floor}");
        }
        assert!(incarnation_clock() > 1_700_000_000_000_000);
    }

    #[test]
    fn incarnation_and_sequence_are_one_ordered_position() {
        use PositionError::ClockRegression;
        for (recorded, received, expected) in [
            (None, (5, 1), Ok(true)),
            (Some((5, 3)), (5, 4), Ok(true)),
            (Some((5, 3)), (5, 3), Ok(false)),
            (Some((5, 3)), (5, 1), Ok(false)),
            // A higher incarnation begins a new numbering: new at any sequence.
            (Some((5, 3)), (6, 1), Ok(true)),
            // A lower one from a live producer is its clock going back.
            (
                Some((5, 3)),
                (4, 9),
                Err(ClockRegression {
                    recorded: 5,
                    received: 4,
                }),
            ),
        ] {
            assert_eq!(
                live_position_is_new(recorded, received),
                expected,
                "{recorded:?} {received:?}"
            );
        }
    }

    #[test]
    fn an_identity_is_one_numbering_of_its_output() {
        let first = producer("cb8af9d6-584e-5f22-aaec-5f4c14d3e5af", "query/out");
        let later = first.clone().with_incarnation(2).unwrap();
        assert!(first.same_output(&later) && first != later);
        assert_eq!(later.incarnation(), 2);
        assert!(first.clone().with_incarnation(0).is_err());
        let other = producer("0b5e5d55-0b44-5c1e-9c55-0d1b2a9f1c33", "query/out");
        assert!(!first.same_output(&other));
        // The marker carries the position, and only its own version reads.
        let output = output(&later);
        let progress = GraphProducerProgress::from_envelope(&output)
            .unwrap()
            .unwrap();
        assert_eq!(progress.position(), (2, 1));
    }

    #[test]
    fn upstream_query_progress_is_its_latest_ancestor_marker() {
        let query_id = "cb8af9d6-584e-5f22-aaec-5f4c14d3e5af";
        let query = producer(query_id, "query/out");
        let query_output = output(&query);
        let transformed = derived(&query_output, "model/out");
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
