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

#![deny(unused)]

//! # drasi-lib
//!
//! Embedded library for running Drasi continuous queries with sources, queries, and reactions.
//!
//! ## Choosing an interface
//!
//! | Task | Start here |
//! |---|---|
//! | Embed Drasi and configure queries | [`DrasiLib`], [`DrasiLibBuilder`], [`Query`], [`config`] |
//! | Assemble in-process components | [`graph`]: component traits, factories, ports, resources and graph control |
//! | Exchange data with application code in process | [`application`]: built-in source, reaction and bootstrap provider |
//! | Read component state, logs or events | [`component_graph::ComponentGraphView`], [`observability`], [`metrics`] |
//! | Supply host-owned storage or configuration services | [`indexes`], [`management`] |
//!
//! Sources, reactions, bootstrap providers, secret stores, identity providers
//! and index providers are plugins. A plugin implements the traits in the
//! [plugin SDK](https://docs.rs/drasi-plugin-sdk), not this
//! crate's graph-owning traits. Its shared messages and codecs come from
//! [`drasi_contracts`]; values come from `drasi-core-types`.
//! The Host SDK connects those plugin operations to this runtime. Do not pass
//! Rust trait objects, resource owners or graph handles across a library boundary.
//!
//! The graph and shared-contract imports refer to the same types:
//!
//! ```
//! use drasi_contracts::ComponentId;
//! use drasi_lib::graph::ComponentId as GraphComponentId;
//!
//! let id: GraphComponentId = ComponentId::generate();
//! assert_eq!(ComponentId::try_new(id.as_str())?, id);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ### Selecting components
//!
//! Source, query and reaction `_by_name` methods take `&ComponentName` and select the
//! exact current component name. A name whose text looks like a UUID is still a
//! name; these methods never parse or fall back to an identity. The name is
//! resolved once before the operation awaits, so a later rename or reuse of the
//! old name cannot retarget that operation.
//!
//! Use the paired `_by_id` method when you already hold a [`config::ComponentId`]:
//!
//! ```no_run
//! # use drasi_lib::{config::ComponentId, DrasiLib};
//! # async fn example(
//! #     core: &DrasiLib,
//! #     query_id: &ComponentId,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! core.start_source_by_name(&drasi_lib::ComponentName::try_new("my-source")?).await?;
//! let rows = core.get_query_results_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
//! let same_rows = core.get_query_results_by_id(query_id).await?;
//! assert_eq!(rows, same_rows);
//! # Ok(())
//! # }
//! ```
//!
//! Use [`QueryConfigurationSnapshot`] for saved settings and
//! [`graph::QueryResultSnapshot`] for result rows. Logging and event
//! history use [`observability`]. Retired query helpers and old import aliases
//! are not part of this breaking release.
//!
//! Some public implementation modules remain hidden from the main documentation
//! index. They are **not crate-private**: existing callers may depend on their
//! imports, so hiding them is not permission to remove them. Prefer the supported
//! entry points above rather than adding dependencies on internal manager or
//! state-guard implementations.
//!
//! ### Ownership and lifetime
//!
//! The graph owns component lifecycle and declared resources. A borrowed service
//! does not grant permission to commit unrelated state or retain it after
//! replacement. Components must retain and join their own background work;
//! cancelling a wait is not completed cleanup. See [`workers`],
//! [`management::ConfigurationSession`] and [`graph::GraphRun`].
//! Query readers observe an existing component; they do not own another evaluator.
//!
//! ## Error Handling
//!
//! [`DrasiLib`] operations and its facades ([`managers`], [`queries::QueryManager`],
//! [`component_graph`], the configuration types and builders) use
//! [`error::Result`], which carries [`DrasiError`]. Use
//! [`DrasiError::classification`] for the public category and
//! [`DrasiError::downcast_ref`] for retained typed causes. Graph control and
//! construction ([`graph::GraphControl`], [`graph::Graph`]) expose
//! [`graph::GraphError`]. Component traits, the graph component building
//! blocks they are written with (the `graph` services such as
//! `DeliveryRunner`, `ComponentState` or `SourceAdmission`) and the in-process
//! application components return `anyhow::Result`, like the plugin/provider
//! traits, so a component's own cause passes through unchanged.
//!
//! Internal modules and plugin trait implementations use `anyhow::Result` for flexibility.
//! The [`DrasiError::Internal`] variant (with `#[from] anyhow::Error`) auto-converts
//! internal errors at the public API boundary via `?`.
//!
//! See the [`error`] module documentation for the full error handling architecture.

// ============================================================================
// Core Public Modules
// ============================================================================

// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks
    )
)]
/// Read-only component inspection.
pub mod component_graph;

/// Fluent builders for DrasiLib and components
pub mod builder;

#[cfg(feature = "test-support")]
pub mod test_support;

/// Component lifecycle status and status-change events.
pub mod component_events;

/// Owned background workers: spawning, cancellation and joined cleanup.
pub mod workers;

/// Error types for drasi-lib
pub mod error;

/// Built-in application source, reaction and bootstrap provider.
pub mod application;
/// The graph runtime and its component, pipe and query contracts.
pub mod graph;
/// Optional desired-configuration management and host-supplied storage contracts.
pub mod management;

// ============================================================================
// Public integration modules
// ============================================================================

/// Component status, source-event and query-result exchange types.
pub mod channels;
/// Component lookup and error-mapping helpers behind the `DrasiLib` facades.
mod component_ops;
/// Inspection behind `DrasiLib` and `ComponentGraphView`.
mod inspection;
/// Implementation of the root-exported `DrasiLib`.
mod lib_core;
/// Query read contracts and query API facades.
pub mod queries;
/// Query snapshot, outbox and live result exchange types.
pub mod query_results;

// Sub-modules for lib_core operations (split for maintainability)
mod lib_core_ops;
/// Per-kind source and reaction operations on the instance graph.
pub mod managers;
/// Initialization flag shared by the `DrasiLib` facades.
mod state_guard;

// Config module needs to be public for configuration types
pub mod config;

// Schema discovery types (separate from configuration)
pub mod schema;

/// Query storage: index providers and storage selection.
pub mod indexes;

/// Processing-time metadata carried with envelopes.
pub use drasi_core_types::profiling;

/// Query output and progress metric snapshots.
pub mod metrics;

/// Component logs, tracing integration and lifecycle-event history.
pub mod observability;

#[cfg(test)]
pub(crate) mod test_helpers;

#[cfg(test)]
mod lifecycle_events_tests;

// ============================================================================
// Clean Public API - Everything Users Need
// ============================================================================

/// Main server type - use `DrasiLib::builder()` to create instances
///
/// # Examples
///
/// ```no_run
/// use drasi_lib::DrasiLib;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let core = DrasiLib::builder()
///     .with_id("my-server")
///     .build()
///     .await?;
/// core.start().await?;
/// # Ok(())
/// # }
/// ```
pub use lib_core::DrasiLib;

pub use lib_core::{ShutdownCompletion, ShutdownOutcome};

/// Error types for drasi-lib
pub use error::{DrasiError, Result};

/// Recovery policy and error types for checkpoint-based recovery
pub use config::RecoveryPolicy;

/// Component status type for monitoring component states
pub use component_events::ComponentStatus;

/// Component event for tracking lifecycle changes
pub use component_events::ComponentEvent;

/// The public component kind reported in events, logs and the graph view
pub use drasi_contracts::ComponentSemanticKind;

/// Dispatch mode for configuring event routing (Broadcast or Channel)
pub use config::DispatchMode;

/// Log level and log message types for component log streaming
pub use observability::{LogLevel, LogMessage};

pub use observability::{
    get_or_init_global_registry, init_component_logging, init_default_subscriber,
    ComponentLogRuntime, GraphTelemetry, LogPolicy, LoggingError, MetricRegistrationContext,
    TelemetryOptions, TelemetryProfile, TelemetrySettings,
};

// ============================================================================
// Configuration Types
// ============================================================================

/// Configuration types
pub use config::{
    AssignedQueryConfig, ConfigurationSnapshot, DrasiLibConfig, QueryConfig,
    QueryConfigurationSnapshot, QueryInputConfig, QueryLanguage, QueryResultConfig, QueryRuntime,
    ReactionRuntime, ReactionSnapshot, RuntimeConfig, SourceRuntime, SourceSnapshot,
};

/// Schema discovery types.
pub use drasi_core_types::{
    ComponentId, ComponentIdentityError, ComponentName, StorageScope, StorePartition,
};

pub use schema::{
    normalize_table_label, GraphNodeSchema, GraphRelationSchema, GraphSchema, NodeSchema,
    PropertySchema, PropertyType, RelationSchema, SourceSchema,
};

/// Storage backend configuration types
pub use indexes::{StorageBackendRef, StorageBackendSpec};

// ============================================================================
// Builder Types (for fluent configuration)
// ============================================================================

/// Fluent builder for DrasiLib instances
pub use builder::DrasiLibBuilder;

/// Fluent builder for query configurations
pub use builder::Query;

/// Async helper to wait for a component to reach a target status without polling.
pub use component_graph::{wait_for_status_by_id, wait_for_status_by_name};
/// Read-only component inspection types derived from ComputationGraph
pub use component_graph::{
    ComponentGraphView, ComponentNode, GraphEdge, GraphSnapshot, RelationshipKind,
};
