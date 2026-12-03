// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::evaluation::variable_value::VariableValue;
use std::collections::BTreeMap;

/// The slot graph of a query part's `MATCH` patterns.
pub mod match_path;

/// The named values of one query row.
pub type QueryVariables = BTreeMap<Box<str>, VariableValue>;

/// Projected changes carry MATCH identities until aggregation replaces them
/// with grouping identities. Removes address before; additions/updates address after.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryPartEvaluationContext {
    /// A row was added.
    Adding {
        /// The added row.
        after: QueryVariables,
        /// The row's match identity.
        row_signature: u64,
    },
    /// A row changed.
    Updating {
        /// The row before the change.
        before: QueryVariables,
        /// The row after the change.
        after: QueryVariables,
        /// The row's match identity.
        row_signature: u64,
    },
    /// A row was removed.
    Removing {
        /// The removed row.
        before: QueryVariables,
        /// The row's match identity.
        row_signature: u64,
    },
    /// An aggregated row changed.
    Aggregation {
        /// The aggregated row before the change, if it existed.
        before: Option<QueryVariables>,
        /// The aggregated row after the change.
        after: QueryVariables,
        /// The names of the grouping keys.
        grouping_keys: Vec<String>,
        /// The before side is a snapshot/default candidate, not necessarily an
        /// already-applied contribution. Downstream PartCurrent decides whether
        /// to revert it; PartDefault remembers the baseline for later removal.
        /// A group-crossing destination snapshot may already be populated.
        default_before: bool,
        /// Reconcile the after side against downstream PartDefault before applying
        /// it. This does not by itself prove that the group has no contributors.
        /// Internal transitions survive even when terminal values are unchanged.
        default_after: bool,
        /// The row's grouping identity.
        row_signature: u64,
    },
    /// Nothing changed.
    Noop,
}

impl QueryPartEvaluationContext {
    /// Returns the row's identity signature; zero for [`Noop`](Self::Noop).
    pub fn row_signature(&self) -> u64 {
        match self {
            Self::Adding { row_signature, .. }
            | Self::Updating { row_signature, .. }
            | Self::Removing { row_signature, .. }
            | Self::Aggregation { row_signature, .. } => *row_signature,
            Self::Noop => 0,
        }
    }

    /// Compares all fields except `row_signature`. Used by test helpers to assert
    /// on result data without needing to predict internal hash values.
    pub fn data_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Adding { after: a, .. }, Self::Adding { after: b, .. }) => a == b,
            (
                Self::Updating {
                    before: ab,
                    after: aa,
                    ..
                },
                Self::Updating {
                    before: bb,
                    after: ba,
                    ..
                },
            ) => ab == bb && aa == ba,
            (Self::Removing { before: a, .. }, Self::Removing { before: b, .. }) => a == b,
            (
                Self::Aggregation {
                    before: ab,
                    after: aa,
                    grouping_keys: ag,
                    default_before: adb,
                    default_after: ada,
                    ..
                },
                Self::Aggregation {
                    before: bb,
                    after: ba,
                    grouping_keys: bg,
                    default_before: bdb,
                    default_after: bda,
                    ..
                },
            ) => ab == bb && aa == ba && ag == bg && adb == bdb && ada == bda,
            (Self::Noop, Self::Noop) => true,
            _ => false,
        }
    }
}
