// Copyright 2025 The Drasi Authors.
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

//! Error types for drasi-lib operations.
//!
//! [`DrasiError`] is the public error of DrasiLib operations; [`Result`] is
//! its alias. The typed causes [`PartialStartError`], [`OperationFailures`] and
//! [`LifecycleReportError`] travel inside it.
//!
//! # Error Handling Architecture
//!
//! drasi-lib uses a three-layer error strategy:
//!
//! | Layer | Error Type | When to Use |
//! |-------|-----------|-------------|
//! | **Public API** | `crate::error::Result<T>` / `DrasiError` | Methods on `DrasiLib`: component, query and inspection operations |
//! | **The graph** | [`crate::graph::GraphError`] | The graph under an instance; a program finds it as a cause |
//! | **Internal modules** | `anyhow::Result<T>` | Runtime internals — use `.context()` for rich chains |
//! | **Component traits** | `anyhow::Result<T>` | `ContinuousModel`, `Reaction` methods |
//!
//! ## Bridge: Internal → Public
//!
//! `DrasiError::Internal(#[from] anyhow::Error)` auto-converts internal `anyhow` errors
//! at the public API boundary via the `?` operator. For errors with known semantics, use
//! the structured variants directly (e.g., `DrasiError::invalid_state()`).
//! When translating an existing failure, attach it with [`DrasiError::with_cause`]
//! rather than discarding it after formatting. Such errors use the existing
//! `Internal` carrier; match [`DrasiError::classification`] for the public category
//! and use [`DrasiError::downcast_ref`] for the retained typed cause.
//!
//! ## Rules
//!
//! - **Public API methods** (on `DrasiLib`, including inspection) must return
//!   `crate::error::Result<T>` with `DrasiError` variants
//! - **Internal modules** should use `anyhow::Result` with `.context("what failed")`
//! - **Plugin trait implementations** should use `anyhow::Result` with `.context()`
//! - **Never** use `anyhow!()` in public API methods — use `DrasiError` constructors
//!
//! # Example
//!
//! ```rust
//! use drasi_lib::error::{DrasiError, Result};
//!
//! fn example(some_operation: impl FnOnce() -> Result<()>) -> Result<()> {
//!     match some_operation() {
//!         Err(error) => match error.classification() {
//!             DrasiError::ComponentNotFound { role, subject } => {
//!                 println!("{} '{}' not found", role, subject);
//!             }
//!             DrasiError::InvalidState { message } => {
//!                 println!("Invalid state: {}", message);
//!             }
//!             _ => return Err(error),
//!         },
//!         Ok(v) => { /* ... */ }
//!     }
//!     Ok(())
//! }
//! # let name = drasi_lib::ComponentName::try_new("example")?;
//! # example(|| Err(DrasiError::component_not_found_by_name("source", &name)))?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::{ComponentId, ComponentName};
use thiserror::Error;

/// The cause of a [`DrasiLib::stop`](crate::DrasiLib::stop) or a
/// [`DrasiLib::shutdown`](crate::DrasiLib::shutdown) that failed
/// ([`DrasiError::downcast_ref`]): what came of each component.
pub use crate::graph::names_of_the_engine::LifecycleReportError;

/// The words a message uses for a component role: the `continuousModel`
/// collection reads as "continuous model".
fn component_noun(role: &str) -> &str {
    match role {
        "continuousModel" => "continuous model",
        other => other,
    }
}

/// What a failed operation was applied to: a component by UUID or name, or a
/// non-component owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationSubject {
    /// A component selected by UUID.
    Id(ComponentId),
    /// A component selected by name.
    Name(ComponentName),
    /// A graph, by graph ID.
    Graph(String),
}

impl std::fmt::Display for OperationSubject {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => id.fmt(formatter),
            Self::Name(name) => write!(formatter, "named {name}"),
            Self::Graph(id) => id.fmt(formatter),
        }
    }
}

/// A startup that was accepted but did not make every requested component
/// available.
///
/// The instance remains running so callers can inspect failures and call `stop`
/// or `shutdown`; retry `start` only after stopping it.
#[derive(Debug, Error)]
#[error(
    "instance startup was partial; inspect component failures and stop before restarting: {cause}"
)]
#[non_exhaustive]
pub struct PartialStartError {
    /// The failure; often an [`OperationFailures`] with one cause per failed
    /// component or resource.
    #[source]
    pub cause: anyhow::Error,
}

/// A component that a lookup by UUID did not find, carried through internal
/// `anyhow` errors.
///
/// The public API finds this cause without parsing messages.
#[derive(Debug, Error)]
#[error("{} not found: {component_id}", component_noun(.role))]
pub(crate) struct ComponentNotFoundError {
    /// The role looked up, or `"component"` for a role-independent lookup.
    pub role: &'static str,
    /// The UUID that was not found.
    pub component_id: ComponentId,
}

impl ComponentNotFoundError {
    /// Returns the error for a `role` with this UUID.
    pub(crate) fn new(role: &'static str, component_id: ComponentId) -> Self {
        Self { role, component_id }
    }
}

/// The public error of DrasiLib operations.
///
/// Operations that keep an underlying cause return it as [`Self::Internal`]
/// with the public category attached as context, so match
/// [`Self::classification`] rather than the outer variant, and use
/// [`Self::downcast_ref`] to reach typed causes.
///
/// The requests of the change API ([`crate::DrasiLib::apply`], its
/// shortcuts, the operations on one component and the reads beside them)
/// return the answer itself as the outer variant, so that a caller matches
/// it directly: [`Self::Refused`], [`Self::RevisionConflict`],
/// [`Self::RequestConflict`], [`Self::NotFound`], [`Self::NameTaken`],
/// [`Self::RequestRefused`], [`Self::ChangeInProgress`],
/// [`Self::NoOpenChange`], [`Self::ShutDown`] and [`Self::Store`].
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum DrasiError {
    /// No component (source, query, reaction or other) has the requested name or ID.
    #[error("{} '{subject}' not found", component_noun(.role))]
    ComponentNotFound {
        /// The requested component role, or `"component"` for any role.
        role: String,
        /// The exact requested name or ID.
        subject: OperationSubject,
    },

    /// The supplied configuration is invalid.
    #[error("Invalid configuration: {message}")]
    InvalidConfig {
        /// Description of the configuration error
        message: String,
    },

    /// The operation is not valid in the current state.
    #[error("Invalid state: {message}")]
    InvalidState {
        /// Description of the state error
        message: String,
    },

    /// Validation failed (for example builder or input validation).
    #[error("Validation failed: {message}")]
    Validation {
        /// Description of the validation error
        message: String,
    },

    /// A component operation (start, stop, remove and others) failed.
    #[error("Failed to {operation} {} '{subject}': {reason}", component_noun(.role))]
    OperationFailed {
        /// The component role, or the non-component owner's category.
        role: String,
        /// The selected component or non-component owner.
        subject: OperationSubject,
        /// The operation that failed (e.g., "start", "stop", "delete")
        operation: String,
        /// The reason for the failure
        reason: String,
    },

    /// An underlying error, kept with its whole chain.
    ///
    /// It also carries a structured category attached with
    /// [`DrasiError::with_cause`]; use `.source()` to walk the chain.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),

    /// A definition is refused, with every fault at its place in the
    /// definition (for example `reactions.email.config.recipent`). Nothing is
    /// stored.
    #[error("the definition is refused: {0}")]
    Refused(crate::definition::DefinitionError),

    /// The request names a revision that is no longer the current one.
    /// Nothing is stored: read the configuration again and retry.
    #[error("configuration revision conflict: expected {expected}, current {actual}")]
    RevisionConflict {
        /// The revision the request expected.
        expected: u64,
        /// The current revision.
        actual: u64,
    },

    /// The request ID was used for another request.
    #[error("request ID '{request_id}' was already used for another request")]
    RequestConflict {
        /// The request ID.
        request_id: String,
    },

    /// No component, or no snapshot, has this name.
    #[error("nothing is named '{name}'")]
    NotFound {
        /// The name.
        name: String,
    },

    /// A component of the instance already has this name, or a snapshot
    /// already has it.
    #[error("the name '{name}' is taken")]
    NameTaken {
        /// The name.
        name: String,
    },

    /// A start, stop or retry that the component's state does not allow,
    /// with the request that does.
    #[error("{component} is {state}, which refuses this request; {fix}")]
    RequestRefused {
        /// The component's name.
        component: String,
        /// The component's state.
        state: crate::graph::LifecycleState,
        /// What fixes it.
        fix: crate::status::Fix,
    },

    /// An all-or-nothing change is open, so no other definition is accepted.
    /// Nothing is stored: wait for its end with [`crate::DrasiLib::settled`],
    /// or withdraw it with [`crate::DrasiLib::withdraw`], and send the request
    /// again.
    #[error("the all-or-nothing change of revision {open} is in progress; wait for its end (`settled({open})`) or withdraw it (`withdraw({open})`), and send the request again")]
    ChangeInProgress {
        /// The revision of the open change.
        open: u64,
    },

    /// The instance holds an object that the program supplied
    /// ([`crate::Entry::object`]), which no definition and no snapshot can say. Remove the
    /// component first.
    #[error("the program supplied the object of {}, which no definition and no snapshot can hold; remove it first", .components.join(", "))]
    HoldsSuppliedObject {
        /// The names of the components with such an object.
        components: Vec<String>,
    },

    /// The instance keeps its configuration on disk, and the object that the request adds
    /// cannot be kept there, so the instance would keep its configuration no longer. The
    /// request is refused and nothing changes. To accept that, send it with
    /// [`crate::management::ChangeRequest::ending_persistence`]. An instance that keeps its
    /// configuration no longer gives this error no more.
    #[error("the program supplies the object of '{component}', which the configuration store cannot keep, so this instance would keep its configuration no longer; say so with `.ending_persistence()`, or register the type and write an entry")]
    WouldEndPersistence {
        /// The name of the component.
        component: String,
    },

    /// The revision to withdraw is not an all-or-nothing change that is open:
    /// the change has ended, it was best effort, or there is no such
    /// revision. [`crate::DrasiLib::settled`] says how a change ended.
    #[error("the revision is not an open all-or-nothing change, so there is nothing to withdraw; `settled(revision)` says how a change ended")]
    NoOpenChange,

    /// The instance started, and these components have failed: each one's failure
    /// is in [`crate::DrasiLib::needs_fixing`]. One with `auto_start = false` counts
    /// too. The components that started run, and [`crate::DrasiLib::stop`] and
    /// [`crate::DrasiLib::shutdown`] stay available.
    #[error("the instance started without {}: {cause}", .failed.join(", "))]
    PartialStart {
        /// The names of the failed components.
        failed: Vec<String>,
        /// The failure, with one cause per component or resource.
        #[source]
        cause: anyhow::Error,
    },

    /// The instance is shut down: it takes no request any more.
    #[error("the instance is shut down")]
    ShutDown,

    /// The configuration store failed or could not confirm a write. The
    /// cause is a [`crate::management::ManagementError`] or the store's own
    /// error.
    #[error("the configuration store failed: {}", drasi_contracts::ErrorChain(.0))]
    Store(anyhow::Error),
}

// ============================================================================
// Constructor helpers for common error patterns
// ============================================================================

impl DrasiError {
    /// Attaches an underlying failure without changing this error's public category.
    ///
    /// The returned variant is `Internal`, since the other existing variants have
    /// no source field. Use [`Self::classification`] rather than matching the outer
    /// variant when handling errors returned by library operations.
    pub fn with_cause(self, cause: impl Into<anyhow::Error>) -> Self {
        Self::Internal(cause.into().context(self))
    }

    /// Returns the outermost structured public category, also through contexts.
    ///
    /// An unclassified internal error returns itself.
    pub fn classification(&self) -> &Self {
        match self {
            Self::Internal(error) => error
                .downcast_ref::<Self>()
                .map_or(self, Self::classification),
            _ => self,
        }
    }

    /// Returns a retained typed cause, searching `anyhow` contexts and nested sources.
    ///
    /// Errors can contain several failures (for example `GraphError::Cleanup`).
    /// Downcast to that aggregate to inspect all failures; the standard source
    /// chain alone represents only its primary failure.
    pub fn downcast_ref<E: std::error::Error + Send + Sync + 'static>(&self) -> Option<&E> {
        match self {
            Self::Internal(error) | Self::PartialStart { cause: error, .. } => error
                .downcast_ref::<E>()
                .or_else(|| {
                    error
                        .downcast_ref::<Self>()
                        .and_then(Self::downcast_ref::<E>)
                })
                .or_else(|| {
                    error.chain().find_map(|cause| {
                        cause.downcast_ref::<E>().or_else(|| {
                            cause
                                .downcast_ref::<Self>()
                                .and_then(Self::downcast_ref::<E>)
                        })
                    })
                }),
            _ => None,
        }
    }

    /// Returns a [`Self::ComponentNotFound`] for a name.
    pub fn component_not_found_by_name(role: impl Into<String>, name: &ComponentName) -> Self {
        Self::ComponentNotFound {
            role: role.into(),
            subject: OperationSubject::Name(name.clone()),
        }
    }

    /// Returns a [`Self::InvalidConfig`] with this message.
    ///
    /// # Example
    /// ```rust
    /// use drasi_lib::error::DrasiError;
    /// let error = DrasiError::invalid_config("Missing required field 'query'");
    /// assert!(matches!(error, DrasiError::InvalidConfig { .. }));
    /// ```
    pub fn invalid_config(message: impl Into<String>) -> Self {
        DrasiError::InvalidConfig {
            message: message.into(),
        }
    }

    /// An invalid configuration whose reason is an internal error (its whole
    /// context chain); the error stays the cause.
    pub(crate) fn invalid_config_cause(cause: anyhow::Error) -> Self {
        Self::invalid_config(format!(
            "{chain_cause}",
            chain_cause = drasi_contracts::ErrorChain(&cause)
        ))
        .with_cause(cause)
    }

    /// Returns a [`Self::InvalidState`] with this message.
    ///
    /// # Example
    /// ```rust
    /// use drasi_lib::error::DrasiError;
    /// let error = DrasiError::invalid_state("Server must be initialized before starting");
    /// assert!(matches!(error, DrasiError::InvalidState { .. }));
    /// ```
    pub fn invalid_state(message: impl Into<String>) -> Self {
        DrasiError::InvalidState {
            message: message.into(),
        }
    }

    /// Returns a [`Self::Validation`] with this message.
    ///
    /// # Example
    /// ```rust
    /// use drasi_lib::error::DrasiError;
    /// let error = DrasiError::validation("Query string cannot be empty");
    /// assert!(matches!(error, DrasiError::Validation { .. }));
    /// ```
    pub fn validation(message: impl Into<String>) -> Self {
        DrasiError::Validation {
            message: message.into(),
        }
    }

    /// Returns a [`Self::OperationFailed`] for this subject and operation.
    ///
    /// # Example
    /// ```rust
    /// use drasi_lib::error::DrasiError;
    /// let name = drasi_lib::ComponentName::try_new("my-source")?;
    /// let error = DrasiError::operation_failed(
    ///     "source",
    ///     drasi_lib::error::OperationSubject::Name(name),
    ///     "start",
    ///     "Connection refused",
    /// );
    /// assert!(matches!(error, DrasiError::OperationFailed { .. }));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn operation_failed(
        role: impl Into<String>,
        subject: OperationSubject,
        operation: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        DrasiError::OperationFailed {
            role: role.into(),
            subject,
            operation: operation.into(),
            reason: reason.into(),
        }
    }
}

/// The result type of DrasiLib's public operations.
pub type Result<T> = std::result::Result<T, DrasiError>;

impl DrasiError {
    /// The answer an error of the older operation API gives, as the variant
    /// of the change API that names it: a refused definition, a revision or
    /// request conflict, an open change, a store failure or a missing component. Any other
    /// error is returned as it is.
    pub(crate) fn answer(self) -> Self {
        if let Some(refused) = self.downcast_ref::<crate::definition::DefinitionError>() {
            return Self::Refused(refused.clone());
        }
        if let Some(store) = self.downcast_ref::<crate::management::ManagementError>() {
            return match store {
                crate::management::ManagementError::RevisionConflict { expected, actual } => {
                    Self::RevisionConflict {
                        expected: *expected,
                        actual: *actual,
                    }
                }
                crate::management::ManagementError::RequestConflict => Self::RequestConflict {
                    request_id: String::new(),
                },
                crate::management::ManagementError::SnapshotExists(name) => {
                    Self::NameTaken { name: name.clone() }
                }
                crate::management::ManagementError::HoldsSuppliedObject(components) => {
                    Self::HoldsSuppliedObject {
                        components: components.clone(),
                    }
                }
                crate::management::ManagementError::WouldEndPersistence(component) => {
                    Self::WouldEndPersistence {
                        component: component.clone(),
                    }
                }
                crate::management::ManagementError::ChangeInProgress { revision } => {
                    Self::ChangeInProgress { open: *revision }
                }
                crate::management::ManagementError::ChangeNotOpen { .. } => Self::NoOpenChange,
                crate::management::ManagementError::Closed => Self::ShutDown,
                _ => match self {
                    Self::Internal(error) => Self::Store(error),
                    other => other,
                },
            };
        }
        match self.classification() {
            Self::ComponentNotFound {
                subject: OperationSubject::Name(name),
                ..
            } => Self::NotFound {
                name: name.to_string(),
            },
            _ => self,
        }
    }

    /// [`Self::answer`], with the request ID of a request conflict filled in.
    pub(crate) fn answer_for(self, request_id: Option<&str>) -> Self {
        match self.answer() {
            Self::RequestConflict { .. } => Self::RequestConflict {
                request_id: request_id.unwrap_or_default().to_owned(),
            },
            other => other,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RetainedError(std::sync::Arc<anyhow::Error>);

impl From<anyhow::Error> for RetainedError {
    fn from(error: anyhow::Error) -> Self {
        Self(std::sync::Arc::new(error))
    }
}

impl std::fmt::Display for RetainedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", drasi_contracts::ErrorChain(&self.0))
    }
}

impl std::error::Error for RetainedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

pub use drasi_contracts::OperationFailures;

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A retained failure names each message of its chain once, however
    /// many layers repeat it.
    #[test]
    fn a_retained_error_does_not_repeat_its_causes() {
        let error = anyhow::anyhow!("error 3: No such file or directory (os error 2)")
            .context("error 3: No such file or directory (os error 2)")
            .context("permanent delivery failure")
            .context("permanent delivery failure");
        assert_eq!(
            RetainedError::from(error).to_string(),
            "permanent delivery failure: error 3: No such file or directory (os error 2)"
        );
    }

    #[test]
    fn test_component_not_found_display() {
        let name = ComponentName::try_new("my-source").unwrap();
        let err = DrasiError::component_not_found_by_name("source", &name);
        assert_eq!(err.to_string(), "source 'named my-source' not found");
    }

    #[test]
    fn test_invalid_config_display() {
        let err = DrasiError::invalid_config("Missing field");
        assert_eq!(err.to_string(), "Invalid configuration: Missing field");
    }

    #[test]
    fn test_invalid_state_display() {
        let err = DrasiError::invalid_state("Not initialized");
        assert_eq!(err.to_string(), "Invalid state: Not initialized");
    }

    #[test]
    fn test_validation_display() {
        let err = DrasiError::validation("Empty query string");
        assert_eq!(err.to_string(), "Validation failed: Empty query string");
    }

    #[test]
    fn test_operation_failed_display() {
        let err = DrasiError::operation_failed(
            "source",
            OperationSubject::Name(ComponentName::try_new("my-source").unwrap()),
            "start",
            "Connection refused",
        );
        assert_eq!(
            err.to_string(),
            "Failed to start source 'named my-source': Connection refused"
        );
    }

    #[test]
    fn test_internal_error_from_anyhow() {
        let anyhow_err = anyhow::anyhow!("Something went wrong");
        let drasi_err: DrasiError = anyhow_err.into();
        assert!(matches!(drasi_err, DrasiError::Internal(_)));
        assert!(drasi_err.to_string().contains("Something went wrong"));
    }

    #[test]
    fn public_classification_and_typed_cause_survive_contexts() {
        let cause = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "checkpoint denied",
        ))
        .context("saving checkpoint");
        let name = ComponentName::try_new("input").unwrap();
        let error = DrasiError::operation_failed(
            "source",
            OperationSubject::Name(name.clone()),
            "stop",
            cause.to_string(),
        )
        .with_cause(cause);
        let error = DrasiError::from(anyhow::Error::new(error).context("outer operation"));
        assert!(matches!(
            error.classification(),
            DrasiError::OperationFailed { role, subject: OperationSubject::Name(actual), operation, reason }
                if role == "source" && actual == &name
                    && operation == "stop" && reason == "saving checkpoint"
        ));
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn outer_public_classification_wins_over_inner_classification() {
        let inner = DrasiError::invalid_state("not ready");
        let error = DrasiError::operation_failed(
            "query",
            OperationSubject::Name(ComponentName::try_new("q").unwrap()),
            "start",
            inner.to_string(),
        )
        .with_cause(inner);
        assert!(matches!(
            error.classification(),
            DrasiError::OperationFailed { .. }
        ));
    }

    #[test]
    fn unclassified_internal_error_stays_internal() {
        let error = DrasiError::from(anyhow::anyhow!("unclassified"));
        assert!(std::ptr::eq(error.classification(), &error));
        assert!(error.downcast_ref::<std::io::Error>().is_none());
    }

    #[test]
    fn nested_internal_carriers_retain_the_root_error_not_only_its_source() {
        use crate::graph::GraphError;

        let graph_error = GraphError::Component {
            component: crate::test_fixtures::component_id(113),
            operation: "stop",
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied").into(),
        };
        let inner = DrasiError::from(anyhow::Error::new(graph_error));
        let error = DrasiError::from(anyhow::Error::new(inner).context("outer operation"));
        assert!(matches!(
            error.downcast_ref::<GraphError>(),
            Some(GraphError::Component { .. })
        ));
        assert!(error.downcast_ref::<std::io::Error>().is_some());
    }

    #[test]
    fn aggregate_retains_all_causes_and_primary_downcasting() {
        use drasi_contracts::runtime::workers::WorkerCleanupError;

        let failures = OperationFailures::new(
            "shutdown failed",
            vec![
                WorkerCleanupError::TimedOut {
                    timeout: std::time::Duration::from_secs(2),
                }
                .into(),
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied").into(),
            ],
        );
        let error = DrasiError::operation_failed(
            "source",
            OperationSubject::Name(ComponentName::try_new("input").unwrap()),
            "stop",
            failures.to_string(),
        )
        .with_cause(failures);
        assert!(error.downcast_ref::<WorkerCleanupError>().is_some());
        let failures = error
            .downcast_ref::<OperationFailures>()
            .unwrap()
            .failures();
        assert_eq!(failures.len(), 2);
        assert_eq!(
            failures[1].downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn test_error_pattern_matching() {
        let name = ComponentName::try_new("test-source").unwrap();
        let err = DrasiError::component_not_found_by_name("source", &name);

        match err {
            DrasiError::ComponentNotFound {
                role,
                subject: OperationSubject::Name(actual),
            } => {
                assert_eq!(role, "source");
                assert_eq!(actual, name);
            }
            _ => panic!("Expected ComponentNotFound variant"),
        }
    }

    #[test]
    fn test_internal_error_transparent() {
        // Create an anyhow error with a source chain
        let io_error = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let anyhow_err = anyhow::Error::new(io_error).context("Failed to read config");
        let drasi_err: DrasiError = anyhow_err.into();

        // The error should be Internal variant
        assert!(matches!(drasi_err, DrasiError::Internal(_)));

        // The display should show the full chain due to #[error(transparent)]
        let display = drasi_err.to_string();
        assert!(display.contains("Failed to read config"));

        // source() returns the underlying anyhow error's source
        // Note: anyhow wraps errors, so source behavior depends on the chain
        if let DrasiError::Internal(ref anyhow_err) = drasi_err {
            // We can access the anyhow error and its chain
            assert!(anyhow_err.to_string().contains("Failed to read config"));
        }
    }
}
