// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Transient query instrumentation, separate from output/recovery observations.

use super::{ExecutionContext, Result, TelemetryError, TelemetryRecord, TraceContext};
use serde::{Deserialize, Serialize};

/// The collection phase of a query observation.
///
/// Not a component lifecycle or durable processing marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryObservationPhase {
    /// Live processing.
    Steady,
    /// Bootstrap processing.
    Bootstrap,
}

/// The query boundary an observation measures.
///
/// The list is fixed; plugins cannot choose metric names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryObservationKind {
    /// Attribution scope for the host-owned transaction; not a timed phase/span.
    Transaction,
    /// Marks real transaction-owned work without timing the plugin's whole call.
    CommitWork,
    /// Evaluating the query over a change.
    Evaluate,
    /// Preparing an input for evaluation.
    PrepareInput,
    /// Preparing the query's output.
    PrepareOutput,
    /// Finalizing a processing step.
    Finalize,
    /// Processing bootstrap data.
    Bootstrap,
    /// Processing due future evaluations.
    FutureQueue,
    /// Replaying retained output.
    OutputReplay,
}

/// A plugin's request to begin one query observation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryObservationRequest {
    /// The query boundary observed.
    pub kind: QueryObservationKind,
    /// The collection phase.
    pub phase: QueryObservationPhase,
    /// The parent trace context, if any.
    pub parent: Option<TraceContext>,
    /// The number of input changes, if known; at most `i64::MAX`.
    pub change_count: Option<u64>,
}

impl TelemetryRecord for QueryObservationRequest {
    fn validate(&self) -> Result<()> {
        if self
            .change_count
            .is_some_and(|count| count > i64::MAX as u64)
        {
            return Err(TelemetryError::Invalid(
                "query observation count exceeds the supported range".into(),
            ));
        }
        Ok(())
    }
}

/// How an observed query step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryObservationOutcome {
    /// It succeeded.
    Success,
    /// It failed.
    Error,
    /// It was cancelled.
    Cancelled,
}

/// The result that finishes a query observation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryObservationResult {
    /// How the step ended.
    pub outcome: QueryObservationOutcome,
    /// The number of results produced, if known; at most `i64::MAX`.
    pub result_count: Option<u64>,
}

impl TelemetryRecord for QueryObservationResult {
    fn validate(&self) -> Result<()> {
        if self
            .result_count
            .is_some_and(|count| count > i64::MAX as u64)
        {
            return Err(TelemetryError::Invalid(
                "query result count exceeds the supported range".into(),
            ));
        }
        Ok(())
    }
}

/// A query observation event.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum QueryObservationEvent {
    /// An input was received.
    Input {
        /// The phase it was received in.
        phase: QueryObservationPhase,
    },
    /// Results were produced.
    Results {
        /// Rows added.
        added: u64,
        /// Rows updated.
        updated: u64,
        /// Rows deleted.
        deleted: u64,
    },
    /// The size of the query's retained state.
    State {
        /// Entries in the outbox.
        outbox: u64,
        /// Live result rows.
        live: u64,
    },
}

impl TelemetryRecord for QueryObservationEvent {
    fn validate(&self) -> Result<()> {
        let valid = match *self {
            Self::Input { .. } => true,
            Self::Results {
                added,
                updated,
                deleted,
            } => added
                .checked_add(updated)
                .and_then(|value| value.checked_add(deleted))
                .is_some_and(|value| value <= i64::MAX as u64),
            Self::State { outbox, live } => outbox <= i64::MAX as u64 && live <= i64::MAX as u64,
        };
        if !valid {
            return Err(TelemetryError::Invalid(
                "query observation values exceed the supported range".into(),
            ));
        }
        Ok(())
    }
}

/// One running query observation.
///
/// Local Rust integration only. Plugin SDK wrappers use opaque C handles and
/// synchronous callbacks; no trait object crosses the shared-library boundary.
pub trait QueryObservation: Send + Sync {
    /// Returns the observation's execution context.
    fn context(&self) -> ExecutionContext;
    /// Runs `work` inside the observation's scope.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] when the scope cannot be entered.
    fn in_scope(&self, work: &mut dyn FnMut()) -> Result<()>;
    /// Finishes the observation with its result.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`] for an invalid result or an already finished
    /// observation.
    fn finish(&mut self, result: QueryObservationResult) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_counts_reject_overflow_before_crossing_the_boundary() {
        let mut request = QueryObservationRequest {
            kind: QueryObservationKind::Evaluate,
            phase: QueryObservationPhase::Steady,
            parent: None,
            change_count: Some(i64::MAX as u64),
        };
        assert!(request.validate().is_ok());
        request.change_count = Some(u64::MAX);
        assert!(request.validate().is_err());
        assert!(QueryObservationEvent::Results {
            added: u64::MAX,
            updated: 1,
            deleted: 0,
        }
        .validate()
        .is_err());
        assert!(QueryObservationEvent::State {
            outbox: 0,
            live: u64::MAX
        }
        .validate()
        .is_err());
        assert!(QueryObservationResult {
            outcome: QueryObservationOutcome::Success,
            result_count: Some(u64::MAX),
        }
        .validate()
        .is_err());
    }

    #[test]
    fn query_requests_have_no_identity_or_arbitrary_metric_name_override() -> Result<()> {
        let request = QueryObservationRequest {
            kind: QueryObservationKind::PrepareOutput,
            phase: QueryObservationPhase::Steady,
            parent: None,
            change_count: None,
        };
        let mut encoded = serde_json::to_value(request)
            .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
        encoded["metric_name"] = crate::telemetry::metric_names::COMPONENT_UP.into();
        assert!(serde_json::from_value::<QueryObservationRequest>(encoded.clone()).is_err());
        encoded
            .as_object_mut()
            .expect("query request object")
            .remove("metric_name");
        encoded["component_id"] = "another-component".into();
        assert!(serde_json::from_value::<QueryObservationRequest>(encoded).is_err());
        Ok(())
    }
}
