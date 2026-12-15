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

#![warn(unreachable_pub)]
#![deny(unused)]

//! # drasi-lib
//!
//! DrasiLib runs Drasi continuous queries inside your own Rust process.
//! Sources bring changes into a graph, continuous queries (Cypher or GQL)
//! evaluate them incrementally, and reactions deliver the result changes.
//! Each [`DrasiLib`] instance owns one graph runtime ([`graph`]); the
//! instance's source, query and reaction methods operate on that graph.
//!
//! ## Choosing an interface
//!
//! | Task | Start here |
//! |---|---|
//! | Embed Drasi and configure queries | [`DrasiLib`], [`DrasiLibBuilder`], [`Query`], [`config`] |
//! | Assemble in-process components | [`graph`]: component traits, factories, ports, resources and graph control |
//! | Exchange data with application code in process | [`application`]: built-in source, reaction and bootstrap provider |
//! | Keep and change the desired configuration | [`management`] |
//! | Read component state, logs or events | [`component_graph::ComponentGraphView`], [`component_events`], [`observability`], [`metrics`] |
//! | Supply query storage | [`indexes`] |
//!
//! Sources, reactions, bootstrap providers, continuous models, secret stores,
//! identity providers and index providers are plugins. A plugin implements
//! the traits in the [plugin SDK](https://docs.rs/drasi-plugin-sdk), not this
//! crate's graph-owning traits; its shared messages and codecs come from
//! [`drasi_contracts`] and its values from `drasi-core-types`. The Host SDK
//! (`drasi-host-sdk`) loads plugin libraries and connects their operations to
//! this runtime. Do not pass Rust trait objects, resource owners or graph
//! handles across a library boundary.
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
//! ## Building an instance
//!
//! [`DrasiLib::builder`] returns a [`DrasiLibBuilder`]. Each `with_*` setting
//! is independent: calling it again replaces only that setting, and the last
//! call wins whatever the order of the other calls. [`DrasiLibBuilder::with_query`],
//! [`DrasiLibBuilder::with_components`] and
//! [`DrasiLibBuilder::with_component_batch_factory`] add to the instance
//! instead, and [`DrasiLibBuilder::with_index_provider`] adds or replaces the
//! provider of one name.
//!
//! DrasiLib has no built-in query evaluator. A graph definition
//! ([`DrasiLibBuilder::with_definition_yaml`]) declares a query as a
//! continuous model of the query plugin's kind, `drasi.continuous-model/query`, which must
//! be registered with [`DrasiLibBuilder::with_component_factories`] (for
//! example through the Host SDK's `PluginLibrary::register_factories`).
//! Queries declared with [`DrasiLibBuilder::with_query`] or
//! [`DrasiLib::add_continuous_model`] need the plugin's query factory
//! (`PluginLibrary::query_factory`), registered with
//! [`DrasiLibBuilder::with_query_factory`] or [`DrasiLib::register_query_factory`].
//!
//! [`DrasiLibBuilder::build`] validates the settings, opens the configuration
//! store and accepts the initial components and queries;
//! [`DrasiLib::start`] then starts every component whose lifecycle policy has
//! auto-start. [`DrasiLib::stop`] stops them and allows a later start;
//! [`DrasiLib::shutdown`] releases the instance for good.
//!
//! ```no_run
//! use drasi_lib::application::{ApplicationContext, ApplicationSource};
//! use drasi_lib::graph::{ConstructedComponent, FactoryRegistry};
//! use drasi_lib::management::ManagementResourceResolver;
//! use drasi_lib::DrasiLib;
//! use std::{num::NonZeroUsize, sync::Arc};
//!
//! # async fn example(
//! #     factories: FactoryRegistry,
//! #     resources: Arc<dyn ManagementResourceResolver>,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! // `factories` registers the query plugin's `drasi.continuous-model/query` kind and
//! // `resources` resolves the query's store, for example both through the
//! // Host SDK.
//! let core = DrasiLib::builder()
//!     .with_id("my-server")
//!     .with_component_factories(factories)
//!     .with_management_resources(resources)
//!     .with_application_component("events", |context: ApplicationContext| {
//!         let capacity = NonZeroUsize::new(64).expect("nonzero");
//!         let (source, _input) = ApplicationSource::channel_for(&context, capacity)?;
//!         Ok(ConstructedComponent::source(Box::new(source)))
//!     })
//!     .with_definition_yaml(
//!         r#"
//! version: 1
//! sources:
//!   events: {kind: drasi.source/application}
//! continuousModels:
//!   my-query:
//!     kind: drasi.continuous-model/query
//!     inputs: [events]
//!     config: {query: "MATCH (n:Person) RETURN n.name"}
//! "#,
//!     )
//!     .build()
//!     .await?;
//! core.start().await?;
//! # core.shutdown().await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## The graph API
//!
//! [`graph`] holds the runtime's component, pipe, resource and query
//! contracts. On an instance, [`DrasiLib::add_component`] and
//! [`DrasiLib::add_components`] add components and their connections,
//! [`DrasiLib::component_by_name`] and [`DrasiLib::component_by_id`] return a
//! [`graph::ComponentHandle`] for one component's lifecycle,
//! [`DrasiLib::graph_control`] returns the instance's [`graph::GraphControl`],
//! and [`DrasiLib::pipeline`] assembles query pipelines. [`graph::Graph`] runs
//! components without a `DrasiLib` instance.
//!
//! ## Managed configuration
//!
//! Every initialized instance keeps its accepted desired configuration in a
//! [`management::ConfigurationStore`]: the instance's private memory store,
//! or the store passed to [`DrasiLibBuilder::with_configuration_store`]. A
//! persistent store restores its definitions when the instance is built, so
//! the builder then refuses initial queries and components. Definitions are
//! accepted with [`DrasiLib::apply_desired_state`],
//! [`DrasiLib::create_managed_component`] and
//! [`DrasiLib::apply_configuration`], and removed with
//! [`DrasiLib::remove_component`]. A receipt means accepted, not ready:
//! [`DrasiLib::management_status`] and [`DrasiLib::reconcile_desired_state`]
//! report how far the graph has applied it.
//!
//! ## Inspection and events
//!
//! - The `list_*`, `get_*_info_*` and `get_*_status_*` methods describe
//!   sources, queries and reactions. Query results leave DrasiLib only
//!   through a reaction: an application receives them through an
//!   [`application::ApplicationReaction`], declared with
//!   [`application::snapshot_input`] to start from its inputs' current
//!   contents.
//! - [`DrasiLib::component_graph`] returns a read-only
//!   [`ComponentGraphView`]; [`DrasiLib::graph`] returns its [`GraphSnapshot`].
//!   [`DrasiLib::inspect_graph`] and [`DrasiLib::inspect_inventory`] inspect
//!   the graph runtime itself, every continuous model's internals included.
//! - [`DrasiLib::subscribe_all_component_events`] streams every
//!   [`ComponentEvent`]; the `get_*_events_*` and `subscribe_*_events_*`
//!   methods read one component's bounded history.
//!   [`wait_for_status_by_name`] waits for a status without polling.
//! - [`DrasiLib::snapshot_configuration`] and
//!   [`DrasiLib::snapshot_graph_configuration`] capture the current
//!   configuration; [`ContinuousModelSnapshot`] holds a continuous model's
//!   saved settings and [`graph::QueryResultSnapshot`] a Continuous Query's
//!   result rows.
//!
//! ## Observability
//!
//! [`DrasiLibBuilder::build`] installs the process-wide default logging
//! service ([`init_default_subscriber`]), which captures each component's
//! logs. A host with its own `tracing` subscriber composes a
//! [`ComponentLogRuntime`] instead and passes it to
//! [`DrasiLibBuilder::with_component_logging`]. The `subscribe_*_logs_*`
//! methods stream a component's captured logs. Traces and metrics are
//! configured separately with [`DrasiLibBuilder::with_telemetry`];
//! [`DrasiLib::continuous_model_progress_metrics`] and
//! [`DrasiLib::get_continuous_model_output_metrics_by_name`] read query metrics.
//!
//! ## Selecting components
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
//! let status = core.get_continuous_model_status_by_name(&drasi_lib::ComponentName::try_new("my-query")?).await?;
//! let same_status = core.get_continuous_model_status_by_id(query_id).await?;
//! assert_eq!(status, same_status);
//! # Ok(())
//! # }
//! ```
//!
//! ## Errors
//!
//! [`DrasiLib`] operations, [`component_graph`], the configuration types and
//! builders return [`error::Result`], which carries [`DrasiError`]. Match
//! [`DrasiError::classification`] for the public category and use
//! [`DrasiError::downcast_ref`] for retained typed causes such as
//! [`error::PartialStartError`] or [`error::OperationFailures`]. Graph control
//! and construction ([`graph::GraphControl`], [`graph::Graph`]) return
//! [`graph::GraphError`]. Component traits, the graph services components are
//! written with (such as `DeliveryRunner`, `ComponentState` or
//! `SourceAdmission`) and the in-process application components return
//! `anyhow::Result`, like the plugin and provider traits, so a component's
//! own cause passes through unchanged. At the public boundary,
//! [`DrasiError::Internal`] (`#[from] anyhow::Error`) carries such a cause.
//! See [`error`] for the full layering.
//!
//! ## Runtime requirements
//!
//! Call DrasiLib from inside a Tokio runtime: the instance spawns its
//! graph-owned tasks on the ambient runtime. Every API works on a
//! current-thread runtime; nothing uses `block_in_place` or other
//! multi-thread-only Tokio features. A multi-thread runtime lets independent
//! components run CPU work in parallel.
//!
//! ## Ownership and lifetime
//!
//! The graph owns component lifecycle and declared resources. A borrowed service
//! does not grant permission to commit unrelated state or retain it after
//! replacement. Components must retain and join their own background work;
//! cancelling a wait is not completed cleanup. See [`workers`],
//! [`management::ConfigurationSession`] and [`graph::GraphRun`].
//! Query readers observe an existing component; they do not own another evaluator.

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
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
pub mod component_graph;

pub mod builder;

#[cfg(feature = "test-support")]
pub mod test_support;
/// Unit tests share the lifecycle contexts of the `test-support` feature.
#[cfg(all(test, not(feature = "test-support")))]
mod test_support {
    #[allow(dead_code, reason = "unit tests use only some of the shared contexts")]
    pub(crate) mod lifecycle_contexts;
    #[allow(dead_code, reason = "unit tests use only some of the results view")]
    pub(crate) mod results;
}

pub mod component_events;

/// Owned background workers: spawning, cancellation and joined cleanup.
pub mod workers;

pub mod error;

pub mod application;
/// Graph definitions: one YAML document that describes a whole graph.
pub mod definition;
pub mod graph;
pub mod management;

// ============================================================================
// Public integration modules
// ============================================================================

pub mod channels;
/// Implementation of the root-exported `DrasiLib`, its per-kind operations
/// and the inspection behind it.
mod lib_core;
pub mod queries;
pub mod query_results;

/// Instance and query configuration, runtime settings and configuration snapshots.
pub mod config;

/// Source-data schema discovery types (not configuration schemas).
pub mod schema;

pub mod indexes;

/// Processing-time metadata carried with envelopes.
pub use drasi_core_types::profiling;

pub mod metrics;

pub mod observability;

/// Fixtures shared by the unit tests.
#[cfg(test)]
pub(crate) mod test_fixtures;

// ============================================================================
// Clean Public API - Everything Users Need
// ============================================================================

pub use lib_core::DrasiLib;

pub use lib_core::{ShutdownCompletion, ShutdownOutcome};

/// The public error type and the result alias of DrasiLib operations.
pub use error::{DrasiError, Result};

/// What a persistent query does when a source cannot resume from its checkpoint.
pub use config::RecoveryPolicy;

/// A component's lifecycle status.
pub use component_events::ComponentStatus;

/// A component status change or membership event.
pub use component_events::ComponentEvent;

/// The public component kind reported in events, logs and the graph view.
pub use drasi_contracts::ComponentSemanticKind;

/// Captured component log records and their level.
pub use observability::{LogLevel, LogMessage};

pub use observability::{
    get_or_init_global_registry, init_component_logging, init_default_subscriber,
    ComponentLogRuntime, GraphTelemetry, LogPolicy, LoggingError, MetricRegistrationContext,
    TelemetryOptions, TelemetryProfile, TelemetrySettings,
};

// ============================================================================
// Configuration Types
// ============================================================================

/// Instance, query and snapshot configuration types.
pub use config::{
    AssignedContinuousModelConfig, AssignedQueryConfig, ConfigurationSnapshot,
    ContinuousModelConfig, ContinuousModelEntry, ContinuousModelRuntime, ContinuousModelSnapshot,
    DrasiLibConfig, QueryConfig, QueryInputConfig, QueryLanguage, QueryResultConfig,
    ReactionRuntime, ReactionSnapshot, RuntimeConfig, SourceRuntime, SourceSnapshot,
};

/// Component identities and storage scoping, shared with plugins.
pub use drasi_core_types::{
    ComponentId, ComponentIdentityError, ComponentName, StorageScope, StorePartition,
};

/// Source-data schema discovery types.
pub use schema::{
    normalize_table_label, GraphNodeSchema, GraphRelationSchema, GraphSchema, NodeSchema,
    PropertySchema, PropertyType, RelationSchema, SourceSchema,
};

/// A query's storage selection: a named index provider or inline storage.
pub use indexes::{StorageBackendRef, StorageBackendSpec};

// ============================================================================
// Builder Types (for fluent configuration)
// ============================================================================

/// The builder of a [`DrasiLib`] instance.
pub use builder::DrasiLibBuilder;

/// The builder of a [`QueryConfig`].
pub use builder::Query;

/// One component of a graph definition, written in code for
/// [`DrasiLibBuilder::with_source`] and the other role methods.
pub use builder::Entry;

/// What a host's registered plugins supply, set at once with
/// [`DrasiLibBuilder::with_plugins`].
pub use builder::PluginSet;

/// Waits for a component to reach a status, without polling.
pub use component_graph::{wait_for_status_by_id, wait_for_status_by_name};
/// Read-only component inspection types derived from the graph's registry publications.
pub use component_graph::{
    ComponentGraphView, ComponentNode, GraphEdge, GraphSnapshot, RelationshipKind,
};
