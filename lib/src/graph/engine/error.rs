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

//! Graph errors and results.

use super::*;

pub(crate) type GraphResult<T> = std::result::Result<T, GraphError>;

/// `": cause"` (with the cause's chain) when there is a cause.
fn cause_suffix(source: Option<&anyhow::Error>) -> String {
    source
        .map(|source| {
            format!(
                ": {chain_source}",
                chain_source = drasi_contracts::ErrorChain(source)
            )
        })
        .unwrap_or_default()
}

impl GraphError {
    /// An invalid topology with no further cause.
    pub(crate) fn topology(reason: impl Into<String>) -> Self {
        Self::Topology {
            reason: reason.into(),
            source: None,
        }
    }

    /// An invalid topology, keeping the error that found it as the cause.
    pub(crate) fn topology_cause(
        reason: impl Into<String>,
        source: impl Into<anyhow::Error>,
    ) -> Self {
        Self::Topology {
            reason: reason.into(),
            source: Some(source.into()),
        }
    }

    /// A broken graph invariant (see [`Self::Internal`]).
    pub(crate) fn internal(context: impl Into<String>) -> Self {
        Self::Internal {
            context: context.into(),
            source: None,
        }
    }

    /// A broken graph invariant, keeping its cause.
    pub(crate) fn internal_cause(
        context: impl Into<String>,
        source: impl Into<anyhow::Error>,
    ) -> Self {
        Self::Internal {
            context: context.into(),
            source: Some(source.into()),
        }
    }
}

/// Errors retain the original component/provider cause; no rollback or retry is
/// implied.
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    #[error(transparent)]
    LifecycleTimeout(#[from] super::super::LifecycleTimeoutError),
    #[error(transparent)]
    Poisoned(#[from] drasi_contracts::sync::Poisoned),
    #[error(transparent)]
    Contract(#[from] ContractError),
    /// The data flow of the graph does not take a connection into `component`. The
    /// component stays in the graph with this failure until the connection changes.
    #[error("component {component} cannot read this input: {reason}")]
    ConnectionRefused {
        component: ComponentId,
        reason: String,
    },
    #[error("component {component} validation failed: {source}")]
    Validation {
        component: ComponentId,
        #[source]
        source: anyhow::Error,
    },
    #[error("component UUID already belongs to {existing}")]
    DuplicateComponentId { existing: Box<ComponentConflict> },
    #[error("component name already belongs to {existing}")]
    DuplicateComponentName { existing: Box<ComponentConflict> },
    #[error("externally assigned component UUID {component} is not permitted; create the component through DrasiLib or enable allowExternalComponentIds when constructing the instance")]
    ExternalComponentId { component: ComponentId },
    #[error("resolving graph-owned component references failed: {source}")]
    ReferenceResolution { source: anyhow::Error },
    #[error("invalid graph topology: {reason}{}", cause_suffix(.source.as_ref()))]
    Topology {
        reason: String,
        #[source]
        source: Option<anyhow::Error>,
    },
    /// An invariant of the graph itself broke, not a property of the
    /// requested topology: an identity counter is exhausted, a binding or
    /// owner the graph created is missing, or a framework service (telemetry,
    /// logging) cannot be bound. Terminal.
    #[error("internal graph failure: {context}{}", cause_suffix(.source.as_ref()))]
    Internal {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },
    #[error("cannot start graph in state {state:?}")]
    InvalidState { state: GraphState },
    #[error("graph revision changed: expected {expected:?}, actual {actual:?}")]
    StaleRevision {
        expected: GraphRevision,
        actual: GraphRevision,
    },
    #[error("reconciliation impact changed at revision {revision:?}; obtain a new preview")]
    StalePreview { revision: GraphRevision },
    #[error("observation or command targets an obsolete component generation or operation")]
    StaleGeneration,
    #[error("the graph controller is closed")]
    ControllerClosed,
    #[error("graph {graph} run {run_epoch} driver failed: {source}")]
    Driver {
        graph: Arc<str>,
        run_epoch: u64,
        #[source]
        source: anyhow::Error,
    },
    #[error("the graph observation queue is full")]
    ObservationQueueFull,
    #[error("a conflicting component lifecycle operation is still in progress")]
    OperationInProgress,
    #[error("reconciliation did not reach its processing or cleanup boundary before the deadline")]
    ReconciliationTimeout,
    #[error("no selected component could be activated; inspect the per-component startup report")]
    StartupIncomplete,
    #[error("the component is to run, and the instance does not run")]
    InstanceNotRunning,
    #[error("component {component} construction failed: {source}")]
    Creation {
        component: ComponentId,
        disposition: super::super::FailureDisposition,
        #[source]
        source: anyhow::Error,
    },
    #[error("start of component {component} was superseded by a later stop before it began")]
    StartSuperseded { component: ComponentId },
    /// The request is not valid in the component's state
    /// (`spec/component_state.qnt`): nothing was done. After a failed
    /// creation the valid request is a retry.
    #[error("a {request} request for component {component} is not valid while it is {state}")]
    RequestRefused {
        component: ComponentId,
        request: &'static str,
        state: super::super::LifecycleState,
    },
    #[error("resource {resource} cleanup failed: {source}")]
    ResourceCleanup {
        resource: ResourceId,
        #[source]
        source: anyhow::Error,
    },
    #[error("resource {resource} construction failed: {source}")]
    ResourceCreation {
        resource: ResourceId,
        #[source]
        source: anyhow::Error,
    },
    #[error("{cause}")]
    Reported {
        #[source]
        cause: Arc<GraphError>,
    },
    #[error("component {component} failed during {operation}: {source}")]
    Component {
        component: ComponentId,
        operation: &'static str,
        #[source]
        source: anyhow::Error,
    },
    #[error("component {component} violated its emission/descriptor contract: {reason}")]
    Emission {
        component: ComponentId,
        reason: String,
    },
    #[error("graph cancelled; accepted/delivered events and effects are not rolled back")]
    Cancelled,
    #[error("component {component} stop exceeded the cleanup deadline")]
    StopTimeout { component: ComponentId },
    #[error("graph cleanup failed (original failure: {primary:?}): {errors:?}")]
    Cleanup {
        #[source]
        primary: Option<Box<GraphError>>,
        errors: Vec<GraphError>,
    },
}

impl From<drasi_core_types::ComponentIdentityError> for GraphError {
    fn from(error: drasi_core_types::ComponentIdentityError) -> Self {
        Self::Contract(error.into())
    }
}

impl GraphError {
    pub fn underlying(&self) -> &GraphError {
        match self {
            Self::Reported { cause } => cause.underlying(),
            error => error,
        }
    }

    /// Whether the same call can go later: something was under way, or the graph has changed
    /// since the call was prepared.
    pub(crate) fn is_only_early(&self) -> bool {
        matches!(
            self.underlying(),
            Self::OperationInProgress
                | Self::StaleGeneration
                | Self::StaleRevision { .. }
                | Self::StalePreview { .. }
                | Self::ReconciliationTimeout
        )
    }
}
