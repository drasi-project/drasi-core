// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use async_trait::async_trait;

use crate::{ChangeEnvelope, OutputReadError, QueryRecoveryIdentity, QueryResultSnapshot};

/// A query output's committed identity and position, without its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryRecoveryHead {
    /// The query output's recovery identity.
    pub identity: QueryRecoveryIdentity,
    /// The committed result sequence.
    pub sequence: u64,
    /// The output generation.
    pub generation: u64,
}

/// One coherent recovery observation of canonical rows and retained history.
#[derive(Clone)]
pub struct QueryRecoveryView {
    /// The query output's recovery identity.
    pub identity: QueryRecoveryIdentity,
    /// The canonical result rows and the sequence they reflect.
    pub snapshot: QueryResultSnapshot,
    /// The oldest retained result sequence, if any history is retained.
    pub oldest_sequence: Option<u64>,
    /// The retained history after the requested sequence, if requested.
    pub retained: Option<Vec<ChangeEnvelope>>,
}

impl QueryRecoveryView {
    /// Returns the committed head this view reflects.
    pub fn head(&self) -> QueryRecoveryHead {
        QueryRecoveryHead {
            identity: self.identity.clone(),
            sequence: self.snapshot.as_of_sequence,
            generation: self.snapshot.generation,
        }
    }
}

/// Why a query's retained history cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum QueryHistoryError {
    /// The history after the requested sequence is no longer retained.
    #[error("query history after {requested} is unavailable; oldest retained sequence {oldest}, latest {latest}")]
    Unavailable {
        /// The sequence requested.
        requested: u64,
        /// The oldest retained sequence.
        oldest: u64,
        /// The latest committed sequence.
        latest: u64,
    },
    /// A history lock was poisoned.
    #[error(transparent)]
    Poisoned(#[from] crate::sync::Poisoned),
    /// The query output is not ready for recovery.
    #[error("query output is not ready for recovery")]
    NotReady,
    /// The query output has no verified producer recovery identity.
    #[error("query output has no verified producer recovery identity")]
    MissingIdentity,
}

impl From<QueryHistoryError> for OutputReadError {
    fn from(error: QueryHistoryError) -> Self {
        match error {
            QueryHistoryError::NotReady => Self::NotReady(error.to_string()),
            QueryHistoryError::Unavailable {
                requested,
                oldest,
                latest,
            } => Self::Gap {
                requested,
                oldest: Some(oldest),
                latest,
            },
            error => Self::Failed(error.into()),
        }
    }
}

/// Read-only access to a query output's recovery state.
///
/// It does not own an evaluator or subscriber cursor.
#[async_trait]
pub trait QueryRecoveryReader: Send + Sync {
    /// Returns the committed head, without transferring rows.
    ///
    /// # Errors
    ///
    /// Returns an [`OutputReadError`] when the output is not ready or retired.
    async fn recovery_head(&self) -> Result<QueryRecoveryHead, OutputReadError>;
    /// Returns a coherent view of the canonical rows and, with `after`, the
    /// retained history after that sequence.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::Gap`] when the history after `after` is no
    /// longer retained, or another [`OutputReadError`] when the output is not
    /// ready or retired.
    async fn recovery_view(&self, after: Option<u64>)
        -> Result<QueryRecoveryView, OutputReadError>;
    /// Waits for a ready observation different from `after`.
    ///
    /// It subscribes before checking the head, so a concurrent publication
    /// cannot be missed.
    ///
    /// # Errors
    ///
    /// Returns an [`OutputReadError`] when the output is retired.
    async fn wait_recovery(
        &self,
        after: Option<&QueryRecoveryHead>,
    ) -> Result<QueryRecoveryHead, OutputReadError>;
}

/// What a query does when its durable output cannot resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueryRecoveryPolicy {
    /// Fails and waits for an explicit reset.
    #[default]
    Strict,
    /// Resets and rebuilds automatically where a reset is allowed.
    AutoReset,
}

/// How a query publishes output relative to its commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum QueryPublicationMode {
    /// Output is published in the same commit as the query's state.
    #[default]
    Atomic,
    /// Output is published after the commit; a pending marker fences
    /// uncertain output until reset/recovery.
    NonAtomic,
}

/// The recovery and publication options of a query.
#[derive(Debug, Clone, Copy, Default)]
pub struct QueryOptions {
    /// What the query does when its durable output cannot resume.
    pub recovery: QueryRecoveryPolicy,
    /// How the query publishes output relative to its commit.
    pub publication: QueryPublicationMode,
}

#[derive(Debug, thiserror::Error)]
/// Why a query cannot resume its durable output. The reset refusals have
/// [`crate::FailureKind::ResetRequired`] (see [`Self::kind`]).
pub enum QueryRecoveryError {
    /// The durable output belongs to a different producer; automatic reset is
    /// forbidden.
    #[error("durable query output belongs to a different producer; automatic reset is forbidden")]
    OwnershipMismatch,
    /// A source subscription requires a reset before the query can resume.
    #[error("source subscription requires reset/rebootstrap before this query can resume")]
    SourceResetRequired,
    /// The query configuration changed.
    #[error("query configuration changed; explicit reset/rebootstrap is required")]
    ConfigurationChanged,
    /// The query's bootstrap did not complete.
    #[error("query bootstrap did not complete; explicit reset/rebootstrap is required")]
    IncompleteBootstrap,
    /// A non-atomic publication is incomplete.
    #[error("non-atomic query output publication is incomplete")]
    PendingPublication,
    /// A query reset did not complete.
    #[error("query reset did not complete")]
    IncompleteReset,
    /// The durable output is inconsistent.
    #[error("inconsistent durable query output: {0}")]
    Inconsistent(String),
}

impl QueryRecoveryError {
    /// Returns [`crate::FailureKind::ResetRequired`] for a refusal an explicit
    /// reset resolves; `None` otherwise.
    pub fn kind(&self) -> Option<crate::FailureKind> {
        match self {
            Self::SourceResetRequired
            | Self::ConfigurationChanged
            | Self::IncompleteBootstrap
            | Self::IncompleteReset => Some(crate::FailureKind::ResetRequired),
            Self::OwnershipMismatch | Self::PendingPublication | Self::Inconsistent(_) => None,
        }
    }
}
