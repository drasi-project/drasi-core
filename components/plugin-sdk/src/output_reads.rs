// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Wires records for output reads. Values reuse the shared graph/record
//! codecs: records carry their schema-encoded payload unchanged and replayed
//! envelopes are binary envelope frames. Provider results,
//! including typed provider errors, are an [`Outcome`] in a successful reply;
//! lifecycle and transport failures use ABI status codes.

use std::{borrow::Cow, num::NonZeroUsize, time::Duration};

use drasi_contracts::{
    GraphProducerIdentity, OutputCapability, OutputCursor, OutputEndpoint, OutputFollowLimits,
    OutputReadError, SchemaDescriptor,
};
use serde::{Deserialize, Serialize};

/// A snapshot or replay larger than the negotiated bounded representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputReadLimit(pub String);

impl std::fmt::Display for OutputReadLimit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "output read limit exceeded: {}", self.0)
    }
}
impl std::error::Error for OutputReadLimit {}

/// A committed logical position: the producer epoch and its logical sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireCursor {
    /// The producer epoch.
    pub producer: GraphProducerIdentity,
    /// The committed logical sequence.
    pub sequence: u64,
}

impl WireCursor {
    /// Returns the wire form of a cursor.
    pub fn new(cursor: &OutputCursor) -> Self {
        Self {
            producer: cursor.producer().clone(),
            sequence: cursor.sequence(),
        }
    }

    /// Returns the cursor.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for an invalid producer identity.
    pub fn into_cursor(self) -> Result<OutputCursor, OutputReadError> {
        OutputCursor::try_new(self.producer, self.sequence)
    }
}

/// One full-image record. `image` is 0 for a full image; any other value is
/// rejected for a snapshot.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRecord<'a> {
    /// The record identity's namespace.
    #[serde(borrow)]
    pub namespace: Cow<'a, str>,
    /// The record identity's key.
    #[serde(borrow, with = "serde_bytes")]
    pub identity: Cow<'a, [u8]>,
    /// The record image: 0 for a full image.
    pub image: u32,
    /// The schema-encoded record payload.
    #[serde(borrow, with = "serde_bytes")]
    pub payload: Cow<'a, [u8]>,
}

/// A complete output snapshot at one cursor.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSnapshot<'a> {
    /// The cursor the snapshot was taken at.
    pub cursor: WireCursor,
    /// The dataset scope.
    pub dataset: String,
    /// The records' schema.
    pub schema: SchemaDescriptor,
    /// The records.
    #[serde(borrow)]
    pub records: Vec<WireRecord<'a>>,
}

/// One binary envelope, encoded by the plugin's registered codec.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFrame<'a> {
    /// The encoded envelope.
    #[serde(borrow, with = "serde_bytes")]
    pub envelope: Cow<'a, [u8]>,
}

/// Committed output after a cursor, through the committed head.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireReplay<'a> {
    /// The cursor the replay starts after.
    pub after: WireCursor,
    /// The committed head the replay reaches.
    pub head: WireCursor,
    /// The replayed envelopes, in order.
    #[serde(borrow)]
    pub envelopes: Vec<WireFrame<'a>>,
}

/// A query output snapshot and its result generation.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireQuerySnapshot<'a> {
    /// The snapshot.
    #[serde(borrow)]
    pub snapshot: WireSnapshot<'a>,
    /// The canonical result generation.
    pub generation: u64,
}

/// A query output replay and its result generation.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireQueryReplay<'a> {
    /// The replay.
    #[serde(borrow)]
    pub replay: WireReplay<'a>,
    /// The canonical result generation.
    pub generation: u64,
}

/// A query output's committed head and result generation.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireQueryHead {
    /// The committed head.
    pub cursor: WireCursor,
    /// The canonical result generation.
    pub generation: u64,
}

/// Metadata-only gauges of a query output.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireQueryObservation {
    /// The committed head.
    pub cursor: WireCursor,
    /// The canonical result generation.
    pub generation: u64,
    /// The hash of the query's configuration.
    pub config_hash: u64,
    /// The number of live result rows.
    pub live_results: u64,
    /// The number of retained outbox entries.
    pub outbox_size: u64,
    /// The oldest retained sequence, if any.
    pub oldest_sequence: Option<u64>,
}

impl WireQueryObservation {
    /// Returns the wire form of an observation.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for a count that does not fit `u64`.
    pub fn new(value: &drasi_contracts::QueryOutputObservation) -> Result<Self, OutputReadError> {
        Ok(Self {
            cursor: WireCursor::new(&value.cursor),
            generation: value.generation,
            config_hash: value.config_hash,
            live_results: u64::try_from(value.live_results)
                .map_err(|_| OutputReadError::invalid("query cardinality exceeds u64"))?,
            outbox_size: u64::try_from(value.outbox_size)
                .map_err(|_| OutputReadError::invalid("query outbox size exceeds u64"))?,
            oldest_sequence: value.oldest_sequence,
        })
    }

    /// Returns the observation.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for an invalid cursor or a count that
    /// does not fit `usize`.
    pub fn into_observation(
        self,
    ) -> Result<drasi_contracts::QueryOutputObservation, OutputReadError> {
        Ok(drasi_contracts::QueryOutputObservation {
            cursor: self.cursor.into_cursor()?,
            generation: self.generation,
            config_hash: self.config_hash,
            live_results: usize::try_from(self.live_results)
                .map_err(|_| OutputReadError::invalid("query cardinality exceeds this host"))?,
            outbox_size: usize::try_from(self.outbox_size)
                .map_err(|_| OutputReadError::invalid("query outbox size exceeds this host"))?,
            oldest_sequence: self.oldest_sequence,
        })
    }
}

/// One coherent query snapshot and its retained-history suffix.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireQueryView<'a> {
    /// The snapshot.
    #[serde(borrow)]
    pub snapshot: WireSnapshot<'a>,
    /// The retained history after the snapshot.
    #[serde(borrow)]
    pub retained: WireReplay<'a>,
    /// The canonical result generation.
    pub generation: u64,
    /// The hash of the query's configuration.
    pub config_hash: u64,
}

/// The metadata of a paged snapshot transfer.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSnapshotMetadata {
    /// The cursor the snapshot was taken at.
    pub cursor: WireCursor,
    /// The dataset scope.
    pub dataset: String,
    /// The records' schema.
    pub schema: SchemaDescriptor,
    /// The total number of records.
    pub records: u64,
}

/// The metadata of a paged replay transfer.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireReplayMetadata {
    /// The cursor the replay starts after.
    pub after: WireCursor,
    /// The committed head the replay reaches.
    pub head: WireCursor,
    /// The total number of envelopes.
    pub envelopes: u64,
}

/// Metadata for one immutable provider observation, not separately sampled
/// snapshot/history heads. Counts describe the complete transfer.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum WireReadMetadata {
    /// A snapshot transfer.
    Snapshot(WireSnapshotMetadata),
    /// A replay transfer.
    Replay(WireReplayMetadata),
    /// A query snapshot transfer.
    QuerySnapshot {
        /// The snapshot metadata.
        snapshot: WireSnapshotMetadata,
        /// The canonical result generation.
        generation: u64,
    },
    /// A query replay transfer.
    QueryReplay {
        /// The replay metadata.
        replay: WireReplayMetadata,
        /// The canonical result generation.
        generation: u64,
    },
    /// A query view transfer: a snapshot and its retained history.
    QueryView {
        /// The snapshot metadata.
        snapshot: WireSnapshotMetadata,
        /// The retained-history metadata.
        retained: WireReplayMetadata,
        /// The canonical result generation.
        generation: u64,
        /// The hash of the query's configuration.
        config_hash: u64,
    },
}

/// One bounded page of a transfer.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireReadPage<'a> {
    /// The page number, from one.
    pub index: u64,
    /// Whether this is the last page.
    pub done: bool,
    /// The page's snapshot records.
    #[serde(borrow)]
    pub records: Vec<WireRecord<'a>>,
    /// The page's replayed envelopes.
    #[serde(borrow)]
    pub envelopes: Vec<WireFrame<'a>>,
}

/// Bounds of one non-renewing snapshot/live lease, as nonzero counts and a
/// positive lifetime. Converted to and validated as `OutputFollowLimits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFollowLimits {
    /// The most envelopes the lease retains.
    pub max_envelopes: u64,
    /// The most encoded bytes the lease retains.
    pub max_bytes: u64,
    /// The lease's lifetime, in nanoseconds.
    pub lifetime_nanos: u64,
}

impl WireFollowLimits {
    /// Returns the wire form of follow limits.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for a bound that does not fit `u64`.
    pub fn new(limits: &OutputFollowLimits) -> Result<Self, OutputReadError> {
        let invalid = || OutputReadError::invalid("output follow limits exceed the wire range");
        Ok(Self {
            max_envelopes: u64::try_from(limits.max_envelopes.get()).map_err(|_| invalid())?,
            max_bytes: u64::try_from(limits.max_bytes.get()).map_err(|_| invalid())?,
            lifetime_nanos: u64::try_from(limits.lifetime.as_nanos()).map_err(|_| invalid())?,
        })
    }

    /// Returns the validated follow limits.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Invalid`] for a zero or oversized bound or an
    /// invalid lifetime.
    pub fn into_limits(self) -> Result<OutputFollowLimits, OutputReadError> {
        let invalid = |message: &str| OutputReadError::invalid(message.to_owned());
        let limits = OutputFollowLimits {
            max_envelopes: usize::try_from(self.max_envelopes)
                .ok()
                .and_then(NonZeroUsize::new)
                .ok_or_else(|| invalid("invalid output follow envelope bound"))?,
            max_bytes: usize::try_from(self.max_bytes)
                .ok()
                .and_then(NonZeroUsize::new)
                .ok_or_else(|| invalid("invalid output follow byte bound"))?,
            lifetime: Duration::from_nanos(self.lifetime_nanos),
        };
        limits.validate()?;
        Ok(limits)
    }
}

/// Request for the next lease item. `acknowledged` is the index of the last item
/// the holder observed; a later item is retained by the producer until it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireNext {
    /// The index of the last item the holder observed.
    pub acknowledged: u64,
}

/// One live item. `index` counts delivered items from 1 within the lease.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFollowItem<'a> {
    /// The item's index within the lease, from one.
    pub index: u64,
    /// The encoded envelope.
    #[serde(borrow, with = "serde_bytes")]
    pub envelope: Cow<'a, [u8]>,
}

/// A provider's complete answer. Only `Ok` carries data; every other variant is
/// the corresponding typed [`OutputReadError`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Outcome<T> {
    /// The provider's answer.
    Ok(T),
    /// See [`OutputReadError::NotReady`].
    NotReady(String),
    /// See [`OutputReadError::Gap`].
    Gap {
        /// The sequence the read asked to start after.
        requested: u64,
        /// The oldest retained sequence, if any.
        oldest: Option<u64>,
        /// The latest committed sequence.
        latest: u64,
    },
    /// See [`OutputReadError::EpochChanged`].
    EpochChanged {
        /// The epoch the cursor belongs to.
        requested: GraphProducerIdentity,
        /// The output's current epoch.
        current: GraphProducerIdentity,
    },
    /// See [`OutputReadError::Retired`].
    Retired,
    /// See [`OutputReadError::LeaseExpired`].
    LeaseExpired,
    /// The provider reports its own output as unknown; the reader names it.
    UnknownOutput,
    /// See [`OutputReadError::UnknownComponent`]; the reader names the component.
    UnknownComponent,
    /// The provider reports its own capability as absent; the reader names it.
    Absent,
    /// See [`OutputReadError::Invalid`].
    Invalid(String),
    /// The provider failed.
    Failed(String),
    /// The answer exceeds the bounded representation ([`OutputReadLimit`]).
    Limit(String),
}

impl<T> Outcome<T> {
    /// Returns the outcome of a provider result.
    pub fn from_result(result: Result<T, OutputReadError>) -> Self {
        match result {
            Ok(value) => Self::Ok(value),
            Err(OutputReadError::NotReady(message)) => Self::NotReady(message),
            Err(OutputReadError::Gap {
                requested,
                oldest,
                latest,
            }) => Self::Gap {
                requested,
                oldest,
                latest,
            },
            Err(OutputReadError::EpochChanged { requested, current }) => Self::EpochChanged {
                requested: *requested,
                current: *current,
            },
            Err(OutputReadError::Retired) => Self::Retired,
            Err(OutputReadError::LeaseExpired) => Self::LeaseExpired,
            Err(OutputReadError::UnknownOutput(_)) => Self::UnknownOutput,
            Err(OutputReadError::UnknownComponent(_)) => Self::UnknownComponent,
            Err(OutputReadError::Absent { .. }) => Self::Absent,
            Err(OutputReadError::Invalid(message)) => Self::Invalid(message),
            Err(OutputReadError::Failed(error)) => match error.downcast_ref::<OutputReadLimit>() {
                Some(limit) => Self::Limit(limit.0.clone()),
                None => Self::Failed(format!("{error:#}")),
            },
        }
    }

    /// `endpoint` and `capability` name the output that produced this outcome.
    pub fn into_result(
        self,
        endpoint: &OutputEndpoint,
        capability: OutputCapability,
    ) -> Result<T, OutputReadError> {
        match self {
            Self::Ok(value) => Ok(value),
            Self::NotReady(message) => Err(OutputReadError::NotReady(message)),
            Self::Gap {
                requested,
                oldest,
                latest,
            } => Err(OutputReadError::Gap {
                requested,
                oldest,
                latest,
            }),
            Self::EpochChanged { requested, current } => Err(OutputReadError::EpochChanged {
                requested: Box::new(requested),
                current: Box::new(current),
            }),
            Self::Retired => Err(OutputReadError::Retired),
            Self::LeaseExpired => Err(OutputReadError::LeaseExpired),
            Self::UnknownOutput => Err(OutputReadError::UnknownOutput(endpoint.clone())),
            Self::UnknownComponent => Err(OutputReadError::UnknownComponent(
                endpoint.component.clone(),
            )),
            Self::Absent => Err(OutputReadError::Absent {
                endpoint: endpoint.clone(),
                capability,
            }),
            Self::Invalid(message) => Err(OutputReadError::Invalid(message)),
            Self::Failed(message) => Err(OutputReadError::Failed(anyhow::anyhow!(message))),
            Self::Limit(message) => Err(OutputReadError::Failed(OutputReadLimit(message).into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{ComponentId, PortId, StreamId};

    fn producer() -> GraphProducerIdentity {
        GraphProducerIdentity::new(
            "scope".into(),
            "graph".into(),
            ComponentId::try_new("49a5d640-ec80-4c62-9cdb-1baab036e8be").unwrap(),
            StreamId::try_new("component/out").unwrap(),
            1,
            true,
        )
        .unwrap()
    }

    fn endpoint() -> OutputEndpoint {
        OutputEndpoint::new(
            ComponentId::try_new("49a5d640-ec80-4c62-9cdb-1baab036e8be").unwrap(),
            PortId::try_new("out").unwrap(),
        )
    }

    #[test]
    fn typed_errors_survive_the_wire_unchanged() {
        let requested = producer();
        let current = producer();
        let errors = [
            OutputReadError::NotReady("loading".into()),
            OutputReadError::Gap {
                requested: 3,
                oldest: Some(5),
                latest: 9,
            },
            OutputReadError::EpochChanged {
                requested: Box::new(requested.clone()),
                current: Box::new(current.clone()),
            },
            OutputReadError::Retired,
            OutputReadError::invalid("bad"),
        ];
        for error in errors {
            let bytes = crate::wire::encode(&Outcome::<u64>::from_result(Err(error))).unwrap();
            let outcome: Outcome<u64> = crate::wire::decode(&bytes).unwrap();
            let restored = outcome
                .into_result(&endpoint(), OutputCapability::Replay)
                .unwrap_err();
            match restored {
                OutputReadError::NotReady(message) => assert_eq!(message, "loading"),
                OutputReadError::Gap {
                    requested,
                    oldest,
                    latest,
                } => assert_eq!((requested, oldest, latest), (3, Some(5), 9)),
                OutputReadError::EpochChanged {
                    requested: got_requested,
                    current: got_current,
                } => assert_eq!(
                    (*got_requested, *got_current),
                    (requested.clone(), current.clone())
                ),
                OutputReadError::Retired => {}
                OutputReadError::Invalid(message) => assert_eq!(message, "bad"),
                other => panic!("unexpected error {other:?}"),
            }
        }
    }

    #[test]
    fn limits_and_failures_remain_distinct_and_never_become_success() {
        let limit = Outcome::<u64>::from_result(Err(OutputReadError::Failed(
            OutputReadLimit("too large".into()).into(),
        )));
        assert!(matches!(limit, Outcome::Limit(_)));
        let error = limit
            .into_result(&endpoint(), OutputCapability::Snapshot)
            .unwrap_err();
        let OutputReadError::Failed(error) = error else {
            panic!("limit must be an explicit failure")
        };
        assert!(error.downcast_ref::<OutputReadLimit>().is_some());
        assert!(matches!(
            Outcome::<u64>::from_result(Err(OutputReadError::Failed(anyhow::anyhow!("boom")))),
            Outcome::Failed(_)
        ));
    }

    #[test]
    fn provider_absence_is_attributed_to_the_reading_output() {
        let error = Outcome::<u64>::Absent
            .into_result(&endpoint(), OutputCapability::Replay)
            .unwrap_err();
        assert!(matches!(
            error,
            OutputReadError::Absent {
                capability: OutputCapability::Replay,
                ..
            }
        ));
    }
}
