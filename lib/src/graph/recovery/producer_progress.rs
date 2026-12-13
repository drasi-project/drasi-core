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

use std::{collections::BTreeMap, sync::Arc};

use bytes::Bytes;
use drasi_core::interface::{CheckpointKey, CheckpointStore, IndexError, SourceCheckpoint};
use serde::{Deserialize, Serialize};

use crate::graph::{
    ChangeEnvelope, ComponentId, GraphChangeCodec, SourceProgressKey, StreamId, SystemMetadata,
};

pub(in crate::graph) const INPUT_OWNER_PREFIX: &str = "computation:input-owner:";

pub(in crate::graph) fn producer_owner_key(stream: &StreamId) -> CheckpointKey {
    CheckpointKey::Stream(stream.clone()).associated(INPUT_OWNER_PREFIX)
}

use drasi_contracts::has_distinct_producer_lineage;
pub use drasi_contracts::{GraphProducerIdentity, GraphProducerProgress};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::graph) struct QueryInputOwner {
    version: u32,
    identity: crate::graph::QueryRecoveryIdentity,
    generation: u64,
}

impl QueryInputOwner {
    pub(in crate::graph) fn validate(&self, persistent: bool) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.version == 1,
            "unsupported query input identity version"
        );
        self.identity.validate()?;
        anyhow::ensure!(
            !persistent || self.identity.incarnation().is_none(),
            "transaction processing cannot recover through a volatile query"
        );
        Ok(())
    }
}

/// The existing graph input identity and replay rules, shared by linked and
/// processing adapters. This value does not publish or commit progress.
pub struct GraphInputProgress {
    stream: StreamId,
    transport_sequence: Option<u64>,
    pub(crate) key: CheckpointKey,
    pub(crate) identity: SourceProgressKey,
    pub(crate) sequence: u64,
    pub(crate) position: Option<Bytes>,
    pub(crate) producer: Option<GraphProducerIdentity>,
    /// Without a producer marker of its own, the graph's stamp of the output
    /// whose numbering `sequence` follows: the immediate producer's, or the
    /// origin's on a bound path. Its incarnation orders the input's position.
    numbering: Option<GraphProducerIdentity>,
    volatile_producer: bool,
    pub(in crate::graph) positioned: Option<Box<PositionedInput>>,
    order: InputOrder,
}

/// The version of a recorded input owner that is a producer's own marker.
const OWNER_PRODUCER: u64 = 1;
/// The version of a recorded input owner that is the graph's stamp.
const OWNER_STAMP: u64 = 2;

/// The producer identity a reader recorded for an input (its owner record),
/// and whether it is the graph's stamp rather than the producer's own marker.
pub(in crate::graph) fn recorded_owner(
    checkpoint: &SourceCheckpoint,
) -> anyhow::Result<(GraphProducerIdentity, bool)> {
    anyhow::ensure!(
        checkpoint.sequence == OWNER_PRODUCER || checkpoint.sequence == OWNER_STAMP,
        "invalid input producer identity version"
    );
    let stored: GraphProducerIdentity = serde_json::from_slice(
        checkpoint
            .source_position
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing input producer identity"))?,
    )?;
    stored.validate()?;
    Ok((stored, checkpoint.sequence == OWNER_STAMP))
}

/// The graph's stamp of `stream`'s output in `input`'s history.
fn stamp_of(input: &ChangeEnvelope, stream: &StreamId) -> Option<GraphProducerIdentity> {
    GraphProducerProgress::of_stream(input, stream)
        .ok()
        .flatten()
        .filter(GraphProducerProgress::is_stamped)
        .map(|progress| progress.identity().clone())
}

/// How an input's producer position relates to the one the reader recorded
/// from that producer, both `(incarnation, sequence)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputOrder {
    /// The same numbering (or none recorded): the sequences decide.
    Recorded,
    /// A higher incarnation: a new numbering, after everything recorded.
    NewNumbering,
    /// A lower incarnation sent again from a journal: already handled.
    Resent,
}

/// The producer identity a reader recorded for an input, and whether it is
/// the graph's stamp rather than the producer's own marker.
struct RecordedOwner {
    identity: GraphProducerIdentity,
    stamped: bool,
}

pub(in crate::graph) struct PositionedInput {
    pub policy: Option<Arc<crate::graph::InputPositionPolicy>>,
    producer: Option<GraphProducerIdentity>,
    origin_transport: Option<(StreamId, u64)>,
}

/// How a producer relates to the replay progress carried by its outputs.
///
/// Sources originate progress; continuous models declare whether their outputs
/// originate or relay it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProducerBoundary {
    Origin,
    Relay,
}

impl ProducerBoundary {
    pub(crate) fn of(node: &crate::graph::NodeSnapshot) -> Self {
        if node.role != crate::graph::ComponentRole::ContinuousModel {
            return Self::Origin;
        }
        match node
            .descriptor
            .output_progress()
            .unwrap_or(crate::graph::OutputProgress::Relay)
        {
            crate::graph::OutputProgress::Origin => Self::Origin,
            crate::graph::OutputProgress::Relay => Self::Relay,
        }
    }
}

impl GraphInputProgress {
    pub fn for_query(
        input: &ChangeEnvelope,
        owner: Option<&crate::graph::QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        Self::from_envelope(input)?
            .with_transport(input)
            .with_subscriber_boundary(input, owner)
    }

    pub fn identity(&self) -> &SourceProgressKey {
        &self.identity
    }

    pub fn checkpoint(&self) -> SourceCheckpoint {
        SourceCheckpoint::new(self.sequence, self.position.clone())
    }

    pub fn is_duplicate(
        &self,
        saved: Option<&SourceCheckpoint>,
        watermark: Option<u64>,
        owner: Option<&crate::graph::QuerySourceProgress>,
    ) -> anyhow::Result<bool> {
        match self.order {
            InputOrder::NewNumbering => return Ok(false),
            InputOrder::Resent => return Ok(true),
            InputOrder::Recorded => {}
        }
        if let Some(handled) = owner
            .map(|owner| owner.position_handled(self, saved))
            .transpose()?
            .flatten()
        {
            return Ok(handled);
        }
        Ok(watermark.is_some_and(|sequence| sequence >= self.sequence)
            || saved.is_some_and(|saved| saved.sequence >= self.sequence))
    }

    pub fn retain_valid_position(
        &mut self,
        saved: Option<&SourceCheckpoint>,
        component: &ComponentId,
    ) {
        if self
            .position
            .as_ref()
            .is_some_and(|position| position.len() > drasi_contracts::MAX_SOURCE_POSITION_BYTES)
        {
            log::warn!("Query {component} retains its last valid checkpoint cursor because the new source position is oversized");
            self.position = saved.and_then(|saved| saved.source_position.clone());
        }
    }

    pub(in crate::graph) fn from_stream(input: &ChangeEnvelope, sequence: u64) -> Self {
        let mut progress = Self::from_system(input.system(), sequence);
        progress.numbering = stamp_of(input, input.system().stream());
        progress
    }

    fn from_system(system: &Arc<SystemMetadata>, sequence: u64) -> Self {
        let stream = system.stream().clone();
        Self {
            key: crate::graph::query::progress_key(&stream, None),
            identity: SourceProgressKey::Stream(stream.clone()),
            stream,
            transport_sequence: None,
            sequence,
            position: system.source_position().cloned(),
            producer: None,
            numbering: None,
            volatile_producer: false,
            positioned: None,
            order: InputOrder::Recorded,
        }
    }

    pub fn from_envelope(input: &ChangeEnvelope) -> anyhow::Result<Self> {
        Self::from_boundary(input, input.system(), has_distinct_producer_lineage(input))
    }

    pub(in crate::graph) fn from_processing_input(
        input: &ChangeEnvelope,
        progress_owner: Option<&crate::graph::QuerySourceProgress>,
        producer: Option<ProducerBoundary>,
    ) -> anyhow::Result<(Self, Option<QueryInputOwner>)> {
        let query_input = crate::graph::QueryChangeCodec::is_query_output(input);
        let immediate = if query_input {
            GraphProducerProgress::from_query_envelope(input)?
        } else {
            GraphProducerProgress::from_envelope(input)?
        };
        if immediate.is_some() {
            return Ok((Self::from_envelope(input)?, None));
        }
        let fallback = SourceProgressKey::Stream(input.system().stream().clone());
        let bound = progress_owner
            .map(|owner| owner.input_binding(input, &fallback))
            .transpose()?
            .flatten()
            .map(|boundary| boundary.producer);
        let query_producer = bound.or(producer) != Some(ProducerBoundary::Relay);
        if query_input && query_producer {
            anyhow::ensure!(
                !crate::graph::QueryChangeCodec::is_snapshot(input)
                    && !crate::graph::QueryChangeCodec::is_progress_only(input),
                "tracked query inputs must be plain result events, not snapshot/skip decisions"
            );
            let owner = QueryInputOwner {
                version: 1,
                identity: crate::graph::QueryRecoveryIdentity::from_envelope(input)?,
                generation: crate::graph::QueryChangeCodec::query_generation(input)?,
            };
            owner.validate(false)?;
            anyhow::ensure!(
                &crate::graph::QueryChangeCodec::metadata(input)?.query_id
                    == owner.identity.query_id(),
                "query input metadata does not match its producer identity"
            );
            let mut progress = Self::from_stream(
                input,
                crate::graph::QueryChangeCodec::query_sequence(input)?,
            );
            // The query's recovery identity orders its sequence.
            progress.numbering = None;
            return Ok((progress, Some(owner)));
        }
        if input.changes().schema() == GraphChangeCodec::schema().descriptor() {
            Ok((Self::from_envelope(input)?, None))
        } else {
            let mut progress = Self::from_stream(input, input.system().sequence());
            if query_input {
                progress.position = None;
            }
            Ok((progress, None))
        }
    }

    fn from_boundary(
        input: &ChangeEnvelope,
        system: &Arc<SystemMetadata>,
        distinct_lineage: bool,
    ) -> anyhow::Result<Self> {
        let (producer, inherited_volatile) = if Arc::ptr_eq(system, input.system()) {
            GraphProducerProgress::read_scoped(input, false)?
        } else {
            GraphProducerProgress::read_boundary(input, system)?
        };
        if let Some(progress) = producer.as_ref() {
            return Ok(Self {
                stream: system.stream().clone(),
                transport_sequence: None,
                key: crate::graph::query::progress_key(system.stream(), None),
                identity: SourceProgressKey::Stream(system.stream().clone()),
                sequence: progress.sequence(),
                position: None,
                producer: Some(progress.identity().clone()),
                numbering: None,
                volatile_producer: !progress.identity().persistent(),
                positioned: None,
                order: InputOrder::Recorded,
            });
        }
        if distinct_lineage {
            let mut progress = Self::from_system(system, system.sequence());
            progress.numbering = stamp_of(input, system.stream());
            // Inherited source metadata is causal history, not this producer's cursor.
            progress.position = None;
            // Lineage alone does not declare durability; an explicit volatile
            // ancestor still cannot become a durable boundary by derivation.
            progress.volatile_producer = inherited_volatile;
            return Ok(progress);
        }
        if let Some((source, sequence)) =
            crate::graph::SourceTransactionCodec::replay_progress(input)?
        {
            return Ok(Self {
                stream: system.stream().clone(),
                transport_sequence: Some(system.sequence()),
                key: crate::graph::query::progress_key(system.stream(), Some(&source)),
                identity: SourceProgressKey::Source(source),
                sequence,
                position: system.source_position().cloned(),
                producer: None,
                numbering: stamp_of(input, system.stream()),
                volatile_producer: false,
                positioned: None,
                order: InputOrder::Recorded,
            });
        }
        let raw = GraphChangeCodec::source_metadata(input)?;
        let stable = raw.as_ref().and_then(|metadata| {
            metadata
                .sequence
                .map(|sequence| (&metadata.source_id, sequence))
        });
        Ok(Self {
            stream: system.stream().clone(),
            transport_sequence: stable.map(|_| system.sequence()),
            key: crate::graph::query::progress_key(
                system.stream(),
                stable.map(|(source, _)| source),
            ),
            identity: match stable {
                Some((source, _)) => SourceProgressKey::Source(source.to_owned()),
                None => SourceProgressKey::Stream(system.stream().clone()),
            },
            sequence: stable.map_or(system.sequence(), |(_, sequence)| sequence),
            position: raw
                .as_ref()
                .and_then(|metadata| metadata.source_position.as_ref())
                .map(|position| Bytes::copy_from_slice(position))
                .or_else(|| system.source_position().cloned()),
            producer: None,
            numbering: stamp_of(input, system.stream()),
            volatile_producer: false,
            positioned: None,
            order: InputOrder::Recorded,
        })
    }

    pub(in crate::graph) fn with_subscriber_boundary(
        mut self,
        input: &ChangeEnvelope,
        owner: Option<&crate::graph::QuerySourceProgress>,
    ) -> anyhow::Result<Self> {
        let Some(owner) = owner else {
            return Ok(self);
        };
        let Some(boundary) = owner.input_binding(input, &self.identity)? else {
            return Ok(self);
        };
        let origin = boundary.system;
        let producer = GraphProducerProgress::read_boundary(input, &origin)?.0;
        let query_progress = boundary.producer == ProducerBoundary::Origin
            && crate::graph::QueryChangeCodec::is_query_output(input)
            && producer.is_none();
        if origin.stream() != input.system().stream() {
            self = if query_progress {
                let mut progress = Self::from_system(
                    &origin,
                    crate::graph::QueryChangeCodec::query_sequence(input)?,
                );
                progress.position = None;
                progress
            } else {
                Self::from_boundary(input, &origin, boundary.distinct_ancestor)?
            };
            self.stream = input.system().stream().clone();
        }
        if let Some(policy) = &boundary.policy {
            if &self.identity != policy.key() || self.position.is_none() {
                match policy.key() {
                    SourceProgressKey::Source(source) => {
                        if let Some((actual, sequence)) =
                            crate::graph::SourceTransactionCodec::replay_progress(input)?
                        {
                            anyhow::ensure!(
                                &actual == source,
                                "identity-preserving path changed its source identity"
                            );
                            self.sequence = sequence;
                            self.position = origin.source_position().cloned();
                        } else {
                            let metadata =
                                GraphChangeCodec::source_metadata(input)?.ok_or_else(|| {
                                    anyhow::anyhow!("input replay source metadata is missing")
                                })?;
                            anyhow::ensure!(
                                &metadata.source_id == source,
                                "identity-preserving path changed its source identity"
                            );
                            self.sequence = metadata.sequence.ok_or_else(|| {
                                anyhow::anyhow!("input replay source sequence is missing")
                            })?;
                            self.position = metadata
                                .source_position
                                .map(Bytes::from)
                                .or_else(|| origin.source_position().cloned());
                        }
                        self.key = crate::graph::query::progress_key(origin.stream(), Some(source));
                        self.producer = None;
                    }
                    SourceProgressKey::Stream(stream) => {
                        anyhow::ensure!(stream == origin.stream(), "input replay stream changed");
                        self.sequence = if query_progress {
                            crate::graph::QueryChangeCodec::query_sequence(input)?
                        } else {
                            producer
                                .as_ref()
                                .map_or(origin.sequence(), GraphProducerProgress::sequence)
                        };
                        self.position = origin.source_position().cloned();
                        self.key = crate::graph::query::progress_key(stream, None);
                    }
                    SourceProgressKey::Path { .. } => {
                        anyhow::bail!("an ordering rule is keyed by its source or stream")
                    }
                }
                self.identity = policy.key().clone();
            }
        } else if boundary.path.len() > 1 {
            // Without an ordering rule, the path is ordered by the producer's
            // own output numbering. Source metadata naming another component
            // is provenance the producer inherited from its inputs, never its
            // numbering: such a change is numbered on the producer's stream.
            if matches!(&self.identity, SourceProgressKey::Source(source) if source != &boundary.origin)
            {
                self.identity = SourceProgressKey::Stream(origin.stream().clone());
                self.sequence = producer
                    .as_ref()
                    .map_or(origin.sequence(), GraphProducerProgress::sequence);
            }
            if !matches!(&self.identity, SourceProgressKey::Source(_)) {
                self.position = None;
            }
            owner.note_path_base(&boundary.origin, &boundary.path, &self.identity);
        }
        // A path through stateless relays keeps its own entry, holding the
        // origin's positions or numbering: it advances at its own rate,
        // independently of the origin's direct edge and of any other path.
        if boundary.path.len() > 1 {
            self.identity = SourceProgressKey::Path {
                producer: boundary.origin.clone(),
                streams: boundary.path.clone(),
            };
            self.key = drasi_core::interface::CheckpointKey::Path {
                producer: boundary.origin.clone(),
                streams: boundary.path.clone(),
            };
        }
        // The bound path follows its origin's numbering, unless the origin
        // marks its own or the query's recovery identity orders it.
        self.numbering = if self.producer.is_none() && !query_progress {
            stamp_of(input, origin.stream())
        } else {
            None
        };
        self.transport_sequence = Some(input.system().sequence());
        self.positioned = Some(Box::new(PositionedInput {
            policy: boundary.policy,
            producer: producer
                .filter(|producer| {
                    self.identity == SourceProgressKey::Stream(producer.identity().stream().clone())
                })
                .map(|producer| producer.identity().clone()),
            origin_transport: (origin.stream() != &self.stream)
                .then(|| (origin.stream().clone(), origin.sequence())),
        }));
        Ok(self)
    }

    pub(in crate::graph) fn with_transport(mut self, input: &ChangeEnvelope) -> Self {
        self.transport_sequence = Some(input.system().sequence());
        self
    }

    pub fn input_producer(&self) -> Option<&GraphProducerIdentity> {
        self.producer.as_ref().or_else(|| {
            self.positioned
                .as_ref()
                .and_then(|positioned| positioned.producer.as_ref())
        })
    }

    pub fn producer(&self) -> Option<&GraphProducerIdentity> {
        self.producer.as_ref()
    }

    /// The graph's stamp of the output whose numbering the input follows,
    /// when it carries no producer marker of its own.
    pub fn numbering(&self) -> Option<&GraphProducerIdentity> {
        self.numbering.as_ref()
    }

    pub fn owner_stream(&self) -> &StreamId {
        self.positioned
            .as_ref()
            .and_then(|position| position.origin_transport.as_ref())
            .map_or(&self.stream, |(stream, _)| stream)
    }

    pub fn owner_key(&self) -> CheckpointKey {
        producer_owner_key(self.owner_stream())
    }

    /// Whether the input begins a new numbering of its producer (a higher
    /// incarnation than the one recorded): its position replaces the recorded
    /// one even when its sequence is lower.
    pub fn starts_numbering(&self) -> bool {
        self.order == InputOrder::NewNumbering
    }

    /// The stream of the input's immediate producer: the edge it arrived on.
    pub fn stream(&self) -> &StreamId {
        &self.stream
    }

    /// Checks that a `persistent` reader can recover this input. A volatile
    /// immediate producer, or a volatile producer behind relays, is accepted
    /// only when the input's connection provides `persistence` (`journaled`,
    /// [`crate::graph::StartContext::persistent_connections`]): the channel
    /// keeps what the producer sent (M1.a).
    pub fn validate_durability(&self, persistent: bool, journaled: bool) -> anyhow::Result<()> {
        anyhow::ensure!(
            !persistent || journaled || !self.volatile_producer,
            "persistent graph processing cannot recover through volatile middleware [M1.a]"
        );
        anyhow::ensure!(
            !persistent
                || journaled
                || self
                    .producer
                    .as_ref()
                    .is_none_or(GraphProducerIdentity::persistent),
            "persistent graph processing cannot recover through a volatile output [M1.a]"
        );
        Ok(())
    }

    pub async fn validate(
        &mut self,
        store: &dyn CheckpointStore,
        persistent: bool,
        journaled: bool,
    ) -> anyhow::Result<Option<SourceCheckpoint>> {
        let saved = store.read_checkpoint(&self.key).await?;
        let owner = store.read_checkpoint(&self.owner_key()).await?;
        self.validate_durability(persistent, journaled)?;
        let owner = owner
            .map(|owner| {
                recorded_owner(&owner)
                    .map(|(identity, stamped)| RecordedOwner { identity, stamped })
            })
            .transpose()?;
        self.validate_recorded(
            saved.as_ref().map(|saved| saved.sequence),
            owner.as_ref(),
            journaled,
        )?;
        Ok(saved)
    }

    /// Orders the input's `(incarnation, sequence)` against the position
    /// recorded from its producer's own marker (`owner`, `saved`); see
    /// [`Self::validate_recorded`].
    ///
    /// # Errors
    ///
    /// As [`Self::validate_recorded`].
    pub fn validate_owner(
        &mut self,
        saved: Option<u64>,
        owner: Option<&GraphProducerIdentity>,
        journaled: bool,
    ) -> anyhow::Result<()> {
        let owner = owner.map(|identity| RecordedOwner {
            identity: identity.clone(),
            stamped: false,
        });
        self.validate_recorded(saved, owner.as_ref(), journaled)
    }

    /// As [`Self::validate_owner`], for an owner the reader recorded from
    /// [`Self::owner_record`]: the identity and whether it is the graph's
    /// stamp.
    ///
    /// # Errors
    ///
    /// As [`Self::validate_owner`].
    pub fn validate_owner_record(
        &mut self,
        saved: Option<u64>,
        owner: Option<(&GraphProducerIdentity, bool)>,
        journaled: bool,
    ) -> anyhow::Result<()> {
        let owner = owner.map(|(identity, stamped)| RecordedOwner {
            identity: identity.clone(),
            stamped,
        });
        self.validate_recorded(saved, owner.as_ref(), journaled)
    }

    /// The owner a reader records for this input: its producer's own marker,
    /// or the graph's stamp of the numbering it follows (`true`).
    pub fn owner_record(&self) -> Option<(&GraphProducerIdentity, bool)> {
        match (&self.producer, &self.numbering) {
            (Some(identity), _) => Some((identity, false)),
            (None, Some(identity)) => Some((identity, true)),
            (None, None) => None,
        }
    }

    /// Orders the input's `(incarnation, sequence)` against the position
    /// recorded from its producer (`owner`, `saved`). A higher incarnation of
    /// a volatile output is a new numbering; a lower one is a resend from a
    /// journal when the input is `journaled`, and otherwise the producer's
    /// clock went back. A durable output's incarnation changes only when it
    /// is recreated or reset, which rebuilds this reader: a different one
    /// from it is refused. The graph's stamp is adopted where nothing, or
    /// another stamp, was recorded; only a producer's own numbering must
    /// follow on without gaps.
    ///
    /// # Errors
    ///
    /// Returns an error when the input belongs to another producer output,
    /// for a durable producer's changed incarnation, for a clock regression,
    /// or for a gap in a durable numbering.
    fn validate_recorded(
        &mut self,
        saved: Option<u64>,
        owner: Option<&RecordedOwner>,
        journaled: bool,
    ) -> anyhow::Result<()> {
        self.order = InputOrder::Recorded;
        let logical = self.producer.is_some();
        // A producer that marked what the reader recorded must keep marking:
        // the graph's stamp does not stand in for its own numbering.
        anyhow::ensure!(
            logical || owner.is_none_or(|owner| owner.stamped),
            "graph input omitted its committed producer identity"
        );
        let Some(identity) = self.producer.clone().or_else(|| self.numbering.clone()) else {
            return Ok(());
        };
        if let Some(owner) = owner {
            if !self.order_against(&identity, &owner.identity, saved, journaled)? {
                return Ok(());
            }
        } else {
            anyhow::ensure!(
                !logical || saved.is_none(),
                "committed input has no producer identity"
            );
        }
        // Volatile streams need epoch fencing too, but do not acquire
        // durable replay's consecutive-history guarantee; nor does a path
        // through relays, which may pass on only some changes, nor the
        // graph's stamp, whose numbering counts every output of its port.
        if logical
            && identity.persistent()
            && !matches!(self.identity, SourceProgressKey::Path { .. })
            && saved.is_none_or(|saved| self.sequence > saved)
        {
            anyhow::ensure!(
                saved.map_or(Some(1), |saved| saved.checked_add(1)) == Some(self.sequence),
                "graph input logical progress has a gap"
            );
        }
        Ok(())
    }

    /// Orders `identity` against the one the reader `recorded` from the same
    /// output: `false` when it begins another numbering, after or before the
    /// recorded one ([`InputOrder`]), so its sequence is not compared.
    fn order_against(
        &mut self,
        identity: &GraphProducerIdentity,
        recorded: &GraphProducerIdentity,
        saved: Option<u64>,
        journaled: bool,
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(
            recorded.same_output(identity),
            "graph input producer identity changed"
        );
        if identity.incarnation() != recorded.incarnation() {
            anyhow::ensure!(
                !recorded.persistent(),
                concat!(
                    "graph input producer identity changed: durable output {} of {} began ",
                    "incarnation {}, but this reader recorded incarnation {} from it; a durable ",
                    "output begins another only when it is recreated or reset, which rebuilds ",
                    "its readers"
                ),
                identity.stream(),
                identity.component_id(),
                identity.incarnation(),
                recorded.incarnation()
            );
            if identity.incarnation() > recorded.incarnation() {
                self.order = InputOrder::NewNumbering;
                return Ok(false);
            }
            if journaled {
                self.order = InputOrder::Resent;
                return Ok(false);
            }
            drasi_contracts::live_position_is_new(
                Some((recorded.incarnation(), saved.unwrap_or(0))),
                (identity.incarnation(), self.sequence),
            )?;
        }
        anyhow::ensure!(
            recorded.persistent() == identity.persistent(),
            "graph input producer identity changed"
        );
        Ok(true)
    }

    pub async fn stage(&self, store: &dyn CheckpointStore) -> Result<(), IndexError> {
        if let Some((identity, stamped)) = self.owner_record() {
            let version = if stamped { OWNER_STAMP } else { OWNER_PRODUCER };
            let bytes = Bytes::from(serde_json::to_vec(identity).map_err(IndexError::other)?);
            store
                .stage_checkpoint(&self.owner_key(), version, Some(&bytes))
                .await?;
        }
        store
            .stage_checkpoint(&self.key, self.sequence, self.position.as_ref())
            .await?;
        self.stage_transport(store).await
    }

    pub async fn stage_transport(&self, store: &dyn CheckpointStore) -> Result<(), IndexError> {
        for (stream, sequence) in self.transport_positions() {
            let key = Self::transport_key(stream);
            let saved = store.read_checkpoint(&key).await?;
            if let Some(saved) = &saved {
                transport_identity(&key, saved)
                    .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
            }
            if saved.as_ref().is_none_or(|saved| saved.sequence < sequence) {
                store.stage_checkpoint(&key, sequence, None).await?;
            }
        }
        Ok(())
    }

    fn transport_key(stream: &StreamId) -> CheckpointKey {
        CheckpointKey::Stream(stream.clone()).associated(INPUT_TRANSPORT_PREFIX)
    }

    pub async fn needs_transport_update(
        &self,
        store: &dyn CheckpointStore,
    ) -> Result<bool, IndexError> {
        let mut changed = false;
        for (stream, sequence) in self.transport_positions() {
            let key = Self::transport_key(stream);
            let saved = store.read_checkpoint(&key).await?;
            if let Some(saved) = &saved {
                transport_identity(&key, saved)
                    .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
            }
            changed |= saved.as_ref().is_none_or(|saved| saved.sequence < sequence);
        }
        Ok(changed)
    }

    pub fn record_transport(&self, checkpoints: &mut BTreeMap<StreamId, u64>) {
        for (stream, sequence) in self.transport_positions() {
            let saved = checkpoints.entry(stream.clone()).or_insert(sequence);
            *saved = (*saved).max(sequence);
        }
    }

    fn transport_positions(&self) -> impl Iterator<Item = (&StreamId, u64)> + '_ {
        self.transport_sequence
            .into_iter()
            .map(|sequence| (&self.stream, sequence))
            .chain(self.positioned.iter().flat_map(|position| {
                position
                    .origin_transport
                    .iter()
                    .map(|(stream, sequence)| (stream, *sequence))
            }))
    }
}

pub(in crate::graph) const INPUT_TRANSPORT_PREFIX: &str = "\0computation:input-transport:v1:";

pub(in crate::graph) fn transport_identity(
    key: &CheckpointKey,
    checkpoint: &SourceCheckpoint,
) -> anyhow::Result<StreamId> {
    let key = key
        .associated_checkpoint(INPUT_TRANSPORT_PREFIX)
        .ok_or_else(|| anyhow::anyhow!("invalid input transport checkpoint"))?;
    let identity = crate::graph::query::progress_identity(key)?;
    anyhow::ensure!(
        checkpoint.source_position.is_none(),
        "invalid input transport checkpoint"
    );
    match identity {
        SourceProgressKey::Stream(stream) => Ok(stream),
        SourceProgressKey::Source(_) | SourceProgressKey::Path { .. } => {
            anyhow::bail!("input transport checkpoint is not a stream")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_progress_is_independent_of_semantic_identity() {
        let node = |role, kind, progress| {
            let mut descriptor =
                crate::graph::ComponentDescriptor::try_new(ComponentId::generate(), Vec::new())
                    .unwrap();
            if let Some(kind) = kind {
                descriptor = descriptor.with_semantic_kind(kind);
            }
            if let Some(progress) = progress {
                descriptor = descriptor.with_output_progress(progress);
            }
            crate::graph::NodeSnapshot {
                name: crate::config::ComponentName::try_new("producer").unwrap(),
                descriptor,
                role,
                completion: None,
                output_streams: Default::default(),
                input_merge: Default::default(),
            }
        };
        assert_eq!(
            ProducerBoundary::of(&node(crate::graph::ComponentRole::Source, None, None)),
            ProducerBoundary::Origin
        );
        assert_eq!(
            ProducerBoundary::of(&node(
                crate::graph::ComponentRole::ContinuousModel,
                Some(crate::graph::ComponentSemanticKind::ContinuousQuery),
                None,
            )),
            ProducerBoundary::Relay
        );
        assert_eq!(
            ProducerBoundary::of(&node(
                crate::graph::ComponentRole::ContinuousModel,
                None,
                Some(crate::graph::OutputProgress::Origin),
            )),
            ProducerBoundary::Origin
        );
    }

    #[test]
    fn validated_stateless_paths_restore_logical_producer_progress_and_both_transports() {
        let stream = StreamId::try_new("producer/out").expect("producer stream");
        let relay = StreamId::try_new("relay/out").expect("relay stream");
        for persistent in [false, true] {
            let mut original =
                GraphChangeCodec::encode_changes(&[], stream.clone(), 17, None).expect("input");
            let identity = GraphProducerIdentity::new(
                "scope".into(),
                "graph".into(),
                crate::test_fixtures::component_id(749),
                stream.clone(),
                1,
                persistent,
            )
            .expect("identity");
            GraphProducerProgress::annotate(&mut original, &identity, 3).expect("progress");
            let relayed = GraphChangeCodec::derive_changes(&original, &[], relay.clone(), 50)
                .expect("stateless relay");
            let owner = crate::graph::QuerySourceProgress::new(
                "graph",
                crate::test_fixtures::component_id(718),
            )
            .expect("progress owner");
            owner
                .bind_input_boundary(
                    identity.component_id(),
                    ProducerBoundary::Relay,
                    None,
                    vec![stream.clone(), relay.clone()],
                )
                .expect("validated path");
            let input = GraphInputProgress::from_envelope(&relayed)
                .expect("transport progress")
                .with_subscriber_boundary(&relayed, Some(&owner))
                .expect("producer progress");
            // Without an ordering rule the relay path keeps its own entry,
            // numbered by the producer's own logical progress.
            assert_eq!(input.sequence, 3);
            assert_eq!(
                input.identity,
                SourceProgressKey::Path {
                    producer: identity.component_id().clone(),
                    streams: vec![stream.clone(), relay.clone()],
                }
            );
            assert_eq!(
                input.key,
                drasi_core::interface::CheckpointKey::Path {
                    producer: identity.component_id().clone(),
                    streams: vec![stream.clone(), relay.clone()],
                }
            );
            assert_eq!(input.producer.as_ref(), Some(&identity));
            assert_eq!(input.volatile_producer, !persistent);
            let mut transports = BTreeMap::new();
            input.record_transport(&mut transports);
            assert_eq!(transports[&stream], 17);
            assert_eq!(transports[&relay], 50);
        }
    }

    #[test]
    fn volatile_progress_retains_epoch_ownership_without_claiming_contiguous_replay() {
        let stream = StreamId::try_new("producer/out").unwrap();
        let identity = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(749),
            stream.clone(),
            1,
        )
        .unwrap();
        let mut envelope = GraphChangeCodec::encode_changes(&[], stream.clone(), 50, None).unwrap();
        GraphProducerProgress::annotate(&mut envelope, &identity, 8).unwrap();
        let mut progress = GraphInputProgress::from_envelope(&envelope).unwrap();
        progress
            .validate_owner(Some(4), Some(&identity), false)
            .unwrap();
        assert!(progress.validate_owner(Some(4), None, false).is_err());
        let other = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(750),
            stream,
            1,
        )
        .unwrap();
        assert!(progress
            .validate_owner(Some(4), Some(&other), false)
            .is_err());
        assert!(progress.validate_durability(true, false).is_err());
    }

    #[test]
    fn transaction_replay_uses_logical_source_progress_not_transport_sequence() {
        use crate::graph::{SourceTransactionBuilder, SourceTransactionLimits};
        use drasi_core::models::{ElementMetadata, ElementReference, SourceChange};
        use std::num::{NonZeroU64, NonZeroUsize};
        let source_id = crate::test_fixtures::component_id(77);
        for sequence in [1, 2] {
            let mut builder = SourceTransactionBuilder::new(
                &source_id,
                SourceTransactionLimits {
                    max_changes: NonZeroUsize::MIN,
                    max_bytes: NonZeroUsize::new(4096).expect("size"),
                    max_duration_ms: NonZeroU64::new(1000).expect("duration"),
                },
            )
            .expect("transaction");
            builder
                .push(SourceChange::Delete {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(source_id.as_str(), "item"),
                        labels: Arc::from([]),
                        effective_from: 1000,
                    },
                })
                .expect("change");
            let envelope = builder
                .commit(
                    Bytes::from_static(b"transaction"),
                    Bytes::from_static(b"commit-position"),
                )
                .expect("commit")
                .into_replay_envelope(
                    StreamId::try_new("stream").expect("stream"),
                    42,
                    sequence,
                    chrono::DateTime::from_timestamp_millis(1000).expect("timestamp"),
                )
                .expect("replay");
            let progress = GraphInputProgress::from_envelope(&envelope).expect("runtime progress");
            assert_eq!(progress.sequence, 42);
            assert_eq!(
                progress.identity,
                SourceProgressKey::Source(source_id.clone())
            );
            assert_eq!(
                progress.position.as_deref(),
                Some(b"commit-position".as_slice())
            );
            assert_eq!(envelope.system().sequence(), sequence);
        }
    }

    #[test]
    fn deriving_does_not_launder_an_explicit_volatile_producer() {
        let stream = StreamId::try_new("first/out").unwrap();
        let mut source = GraphChangeCodec::encode_changes(&[], stream.clone(), 1, None).unwrap();
        let identity = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(451),
            stream,
            1,
        )
        .unwrap();
        GraphProducerProgress::annotate(&mut source, &identity, 1).unwrap();
        let output_stream = StreamId::try_new("second/out").unwrap();
        let derived =
            GraphChangeCodec::derive_changes(&source, &[], output_stream.clone(), 1).unwrap();
        let progress = GraphInputProgress::from_envelope(&derived).unwrap();
        assert!(progress.volatile_producer);
        assert_eq!(progress.identity, SourceProgressKey::Stream(output_stream));
        assert!(GraphProducerProgress::from_envelope(&derived)
            .unwrap()
            .is_none());
    }

    #[test]
    fn lineage_alone_does_not_invent_a_producer_durability_declaration() {
        let source =
            GraphChangeCodec::encode_changes(&[], StreamId::try_new("first/out").unwrap(), 1, None)
                .unwrap();
        let derived = GraphChangeCodec::derive_changes(
            &source,
            &[],
            StreamId::try_new("second/out").unwrap(),
            2,
        )
        .unwrap();
        let progress = GraphInputProgress::from_envelope(&derived).unwrap();
        assert!(!progress.volatile_producer);
        assert!(progress.producer.is_none());
        assert_eq!(progress.sequence, 2);
        assert_eq!(
            progress.identity,
            SourceProgressKey::Stream(StreamId::try_new("second/out").unwrap())
        );
    }

    /// An output of `component`'s numbering `incarnation` at `sequence`,
    /// carrying its producer's marker or the graph's stamp, and the identity
    /// it names.
    fn marked_by(
        incarnation: u64,
        sequence: u64,
        persistent: bool,
        stamped: bool,
    ) -> (ChangeEnvelope, GraphProducerIdentity) {
        let stream = StreamId::try_new("producer/out").unwrap();
        let identity = GraphProducerIdentity::new(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(749),
            stream.clone(),
            incarnation,
            persistent,
        )
        .unwrap();
        let mut envelope = GraphChangeCodec::encode_changes(&[], stream, sequence, None).unwrap();
        if stamped {
            GraphProducerProgress::stamp(&mut envelope, &identity, sequence).unwrap();
        } else {
            GraphProducerProgress::annotate(&mut envelope, &identity, sequence).unwrap();
        }
        (envelope, identity)
    }

    fn marked(
        incarnation: u64,
        sequence: u64,
        persistent: bool,
    ) -> (ChangeEnvelope, GraphProducerIdentity) {
        marked_by(incarnation, sequence, persistent, false)
    }

    /// The reader's decision on a producer's `(incarnation, sequence)`
    /// against its recorded `(incarnation, sequence)`, received through a
    /// journal or live, from the producer's own marker or the graph's stamp:
    /// new, a duplicate, refused as a clock regression, or refused because a
    /// durable output's incarnation changed without the reader being rebuilt.
    #[test]
    fn a_reader_orders_inputs_by_incarnation_and_sequence() {
        #[derive(Debug, PartialEq, Clone, Copy)]
        enum Decision {
            New,
            Duplicate,
            ClockRegression,
            Impostor,
            Gap,
        }
        use Decision::*;
        let recorded = (20, 5);
        for persistent in [false, true] {
            for stamped in [false, true] {
                // Only a durable producer's own numbering must follow on.
                let gap = if persistent && !stamped { Gap } else { New };
                // A durable output's incarnation changes only when it is
                // recreated or reset, which rebuilds its readers.
                let other = |volatile| if persistent { Impostor } else { volatile };
                for (received, journaled, expected) in [
                    ((20, 6), false, New),
                    ((20, 7), false, gap),
                    ((20, 5), false, Duplicate),
                    ((20, 3), true, Duplicate),
                    // A higher incarnation begins a new numbering: its first
                    // changes are new although their sequences are lower.
                    ((21, 1), false, other(New)),
                    ((21, 1), true, other(New)),
                    // A lower incarnation resent from a journal was handled
                    // before the higher one began (crash after the reader's
                    // commit and before the channel's acknowledgement).
                    ((19, 9), true, other(Duplicate)),
                    // From a live producer it is a clock regression.
                    ((19, 9), false, other(ClockRegression)),
                ] {
                    let (envelope, _) = marked_by(received.0, received.1, persistent, stamped);
                    let (_, owner) = marked(recorded.0, recorded.1, persistent);
                    let owner = RecordedOwner {
                        identity: owner,
                        stamped,
                    };
                    let mut progress = GraphInputProgress::from_envelope(&envelope).unwrap();
                    assert_eq!(progress.producer.is_none(), stamped);
                    assert_eq!(progress.numbering.is_some(), stamped);
                    let saved = drasi_core::interface::SourceCheckpoint::new(recorded.1, None);
                    let decision =
                        match progress.validate_recorded(Some(recorded.1), Some(&owner), journaled)
                        {
                            Err(error) if error.to_string().contains("clock went back") => {
                                ClockRegression
                            }
                            Err(error) if error.to_string().contains("rebuilds its readers") => {
                                Impostor
                            }
                            Err(error) if error.to_string().contains("has a gap") => Gap,
                            Err(error) => panic!("{error:#}"),
                            Ok(()) if progress.is_duplicate(Some(&saved), None, None).unwrap() => {
                                Duplicate
                            }
                            Ok(()) => New,
                        };
                    assert_eq!(
                        decision,
                        expected,
                        concat!(
                            "{received:?} journaled={journaled} persistent={persistent} ",
                            "stamped={stamped}"
                        ),
                        received = received,
                        journaled = journaled,
                        persistent = persistent,
                        stamped = stamped
                    );
                    if expected != Impostor {
                        assert_eq!(
                            progress.starts_numbering(),
                            received.0 > recorded.0,
                            "{received:?}"
                        );
                    }
                }
            }
        }
    }

    /// A rebuilt reader has recorded nothing from the producer, so it takes
    /// a durable output's new incarnation from its first change; a reader
    /// that kept its position refuses it.
    #[test]
    fn only_a_rebuilt_reader_takes_a_durable_outputs_new_incarnation() {
        for stamped in [false, true] {
            let (_, before) = marked(20, 5, true);
            let (envelope, _) = marked_by(21, 1, true, stamped);
            let kept = RecordedOwner {
                identity: before,
                stamped,
            };
            let mut progress = GraphInputProgress::from_envelope(&envelope).unwrap();
            let refused = progress
                .validate_recorded(Some(5), Some(&kept), false)
                .unwrap_err();
            assert!(
                refused.to_string().contains("rebuilds its readers"),
                "{refused:#}"
            );
            let mut progress = GraphInputProgress::from_envelope(&envelope).unwrap();
            progress
                .validate_recorded(None, None, false)
                .expect("a rebuilt reader follows the new incarnation");
            assert!(!progress.is_duplicate(None, None, None).unwrap());
        }
    }

    /// A persistent reader takes a volatile producer's output, or one behind
    /// a volatile relay, only through a connection that provides
    /// `persistence`; a persistent producer and a volatile reader need none.
    #[test]
    fn a_persistent_reader_takes_a_volatile_producer_only_through_a_journal() {
        let (volatile, _) = marked(20, 1, false);
        let (durable, _) = marked(20, 1, true);
        let relayed = GraphChangeCodec::derive_changes(
            &volatile,
            &[],
            StreamId::try_new("relay/out").unwrap(),
            1,
        )
        .unwrap();
        for (input, subscriber_persistent, journaled, accepted) in [
            (&volatile, true, false, false),
            (&volatile, true, true, true),
            (&volatile, false, false, true),
            (&relayed, true, false, false),
            (&relayed, true, true, true),
            (&durable, true, false, true),
        ] {
            let progress = GraphInputProgress::from_envelope(input).unwrap();
            let result = progress.validate_durability(subscriber_persistent, journaled);
            assert_eq!(
                result.is_ok(),
                accepted,
                "persistent={subscriber_persistent} journaled={journaled}: {result:?}"
            );
            if let Err(error) = result {
                assert!(error.to_string().contains("[M1.a]"), "{error:#}");
            }
        }
    }

    /// The graph's stamp does not replace the progress an output carries:
    /// the reader keeps its key, sequence and source position, and orders
    /// them by the stamp's incarnation.
    #[test]
    fn a_stamp_orders_the_progress_its_output_carries() {
        let stream = StreamId::try_new("producer/out").unwrap();
        let mut envelope = GraphChangeCodec::encode_changes(&[], stream.clone(), 4, None).unwrap();
        envelope = envelope.derive(
            envelope.id().clone(),
            envelope.changes().clone(),
            SystemMetadata::new(stream.clone(), 4)
                .with_source_position(Bytes::from_static(b"lsn-4")),
        );
        let unstamped = GraphInputProgress::from_envelope(&envelope).unwrap();
        let (_, identity) = marked(20, 4, false);
        GraphProducerProgress::stamp(&mut envelope, &identity, 4).unwrap();
        assert!(GraphProducerProgress::from_envelope(&envelope)
            .unwrap()
            .is_none());
        assert_eq!(
            GraphProducerProgress::of_output(&envelope)
                .unwrap()
                .map(|progress| progress.identity().clone()),
            Some(identity.clone())
        );
        let progress = GraphInputProgress::from_envelope(&envelope).unwrap();
        assert_eq!(progress.identity, unstamped.identity);
        assert_eq!(progress.key, unstamped.key);
        assert_eq!(progress.sequence, unstamped.sequence);
        assert_eq!(progress.position, Some(Bytes::from_static(b"lsn-4")));
        assert_eq!(progress.producer, None);
        assert_eq!(progress.numbering(), Some(&identity));
        // A relay's output is its own producer: its stamp orders it, and its
        // origin's stamp stays beneath it in the history.
        let relay = StreamId::try_new("relay/out").unwrap();
        let mut relayed =
            GraphChangeCodec::derive_changes(&envelope, &[], relay.clone(), 9).unwrap();
        let relay_identity = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(750),
            relay.clone(),
            30,
        )
        .unwrap();
        GraphProducerProgress::stamp(&mut relayed, &relay_identity, 9).unwrap();
        let progress = GraphInputProgress::from_envelope(&relayed).unwrap();
        assert_eq!(progress.numbering(), Some(&relay_identity));
        assert_eq!(
            GraphProducerProgress::of_stream(&relayed, &stream)
                .unwrap()
                .map(|progress| progress.identity().clone()),
            Some(identity)
        );
    }
}
