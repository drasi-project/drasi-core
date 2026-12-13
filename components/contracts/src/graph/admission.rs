// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{ComponentId, ContractError};
use serde::{Deserialize, Serialize};

/// Typed in-process pipe errors; provider errors retain their source chain.
#[derive(Debug, thiserror::Error)]
pub enum PipeError {
    /// The capacity is zero or too large.
    #[error("bounded pipe capacity is outside the supported nonzero range")]
    InvalidCapacity,
    /// An envelope broke its contract.
    #[error(transparent)]
    Contract(#[from] ContractError),
    /// The pipe is closed.
    #[error("pipe is closed")]
    Closed,
    /// The pipe's receiver was already taken.
    #[error("pipe receiver has already been taken")]
    ReceiverTaken,
    #[error("broadcast receiver lagged by {skipped} envelopes")]
    /// A broadcast receiver fell behind and missed envelopes.
    Lagged {
        /// The number of envelopes missed.
        skipped: u64,
    },
    /// The pipe's retained capacity is exhausted.
    #[error("retained pipe capacity is exhausted")]
    CapacityExhausted,
    #[error("retained position {requested} is unavailable; oldest retained position is {oldest}")]
    /// The requested retained position is no longer available.
    PositionUnavailable {
        /// The requested position.
        requested: u64,
        /// The oldest retained position.
        oldest: u64,
    },
    /// Whether durable storage accepted the envelope is unknown.
    #[error("durable acceptance could not be determined: {source}")]
    AcceptanceUnknown {
        /// The storage error.
        #[source]
        source: anyhow::Error,
    },
    /// Whether durable storage recorded the acknowledgement is unknown.
    #[error("durable acknowledgement could not be determined: {source}")]
    AcknowledgementUnknown {
        /// The storage error.
        #[source]
        source: anyhow::Error,
    },
    /// The pipe's backend failed.
    #[error(transparent)]
    Backend(#[from] anyhow::Error),
}

impl From<crate::sync::Poisoned> for PipeError {
    fn from(poisoned: crate::sync::Poisoned) -> Self {
        Self::Backend(poisoned.into())
    }
}

/// Why source admission refused a request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdmissionRejection {
    /// Client admission is not enabled.
    #[error("client admission is not enabled")]
    NotEnabled,
    /// Admission is busy; retry later.
    #[error("admission is busy")]
    Busy,
    /// The producer session is unknown, retired or foreign.
    #[error("unknown, retired or foreign producer session")]
    SessionExpired,
    /// The producer sequence is not the expected next number.
    #[error("producer sequence {received} is not the expected next number {expected:?}")]
    Sequence {
        /// The sequence received.
        received: u64,
        /// The sequence expected, if known.
        expected: Option<u64>,
    },
    /// The sequence is outside the retained receipt window.
    #[error("producer sequence {0} is outside the retained receipt window")]
    ReceiptExpired(u64),
    /// The sequence was already accepted with a different payload.
    #[error("producer sequence {0} was already accepted with a different payload")]
    PayloadConflict(u64),
    /// The producer still has unhandled subscriber obligations.
    #[error("producer still has unhandled subscriber obligations")]
    PendingObligations,
    /// An admission identifier exceeds 256 bytes.
    #[error("admission identifiers must not exceed 256 bytes")]
    IdentifierTooLong,
}

impl From<AdmissionRejection> for PipeError {
    fn from(error: AdmissionRejection) -> Self {
        PipeError::Backend(error.into())
    }
}

/// A registered producer session of source admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProducerSession {
    /// The incarnation of the admission journal's output that issued the
    /// session.
    pub incarnation: u64,
    /// The producing client.
    pub producer: ComponentId,
    /// The session's epoch for this producer.
    pub epoch: u64,
}

/// Proof that source admission accepted an event.
///
/// This receipt proves acceptance at the configured storage boundary, not that
/// a query or external destination has handled the event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionReceipt {
    /// The producer session.
    pub session: ProducerSession,
    /// The accepted producer sequence.
    pub sequence: u64,
    /// The admission position the event was stored at.
    pub position: u64,
}

/// The admission status of a producer session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProducerStatus {
    /// The producer session.
    pub session: ProducerSession,
    /// The next sequence admission expects, if known.
    pub next_sequence: Option<u64>,
    /// The earliest sequence whose receipt is still retained, if any.
    pub earliest_receipt: Option<u64>,
}
