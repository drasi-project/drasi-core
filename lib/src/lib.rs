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
//! identity providers and state stores are plugins. A plugin implements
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
//! call wins whatever the order of the other calls. [`DrasiLibBuilder::with_continuous_model`],
//! [`DrasiLibBuilder::with_components`] and
//! [`DrasiLibBuilder::with_component_batch_factory`] add to the instance
//! instead, and [`DrasiLibBuilder::with_state_store`] adds or replaces the
//! provider of one name.
//!
//! DrasiLib has no built-in query evaluator. A graph definition
//! ([`DrasiLibBuilder::with_definition_yaml`]) declares a query as a
//! continuous model of the query plugin's kind, `drasi.continuous-model/query`, which must
//! be registered with [`DrasiLibBuilder::with_component_factories`] (for
//! example through the Host SDK's `PluginLibrary::register_factories`).
//! A query added with [`DrasiLibBuilder::with_continuous_model`] or
//! [`DrasiLib::add_continuous_model`] is an entry of that kind too, written
//! with [`Query`]; [`DrasiLibBuilder::with_plugins`] registers the factories
//! from a host's plugin registry.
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
//! # core.shutdown().await.result?;
//! # Ok(())
//! # }
//! ```
//!
//! ## The graph API
//!
//! [`graph`] holds the runtime's component, pipe, resource and query
//! contracts. On an instance, a request that supplies a
//! [`graph::ComponentBatch`] ([`management::ChangeRequest::provide`]) adds
//! components built in the process and their connections,
//! [`DrasiLib::graph_control`] returns the instance's [`graph::GraphControl`],
//! whose [`graph::GraphControl::component_handle_by_name`] returns a
//! [`graph::ComponentHandle`] for one component's lifecycle, and
//! [`DrasiLib::pipeline`] assembles query pipelines. [`graph::Graph`] runs
//! components without a `DrasiLib` instance.
//!
//! ## Managed configuration
//!
//! Every initialized instance keeps its accepted desired configuration in a
//! [`management::ConfigurationStore`]: the instance's private memory store,
//! or the store passed to [`DrasiLibBuilder::with_configuration_store`]. A
//! persistent store restores its definitions when the instance is built, so
//! the builder then refuses initial queries and components. Definitions are
//! accepted with [`DrasiLib::apply`] and its shortcuts
//! ([`DrasiLib::add_source`], [`DrasiLib::add_continuous_model`],
//! [`DrasiLib::add_reaction`], [`DrasiLib::update_component`]), and removed
//! with [`DrasiLib::remove_component`]. An answer means accepted, not ready:
//! [`DrasiLib::settled`] waits until the graph has applied it, and
//! [`DrasiLib::status`] reports how far it got.
//!
//! ## Inspection and status
//!
//! - [`DrasiLib::components`] and [`DrasiLib::component`] describe the
//!   components as data ([`status::ComponentInfo`]): role, kind, state,
//!   failure, dependencies and dependents. Query results leave DrasiLib only
//!   through a reaction: an application receives them through an
//!   [`application::ApplicationReaction`], declared with
//!   [`application::snapshot_input`] to start from its inputs' current
//!   contents.
//! - [`DrasiLib::graph`] returns a [`GraphSnapshot`] of the component graph
//!   with its schema. [`DrasiLib::inspect_graph`] and
//!   [`DrasiLib::inspect_inventory`] inspect the graph runtime itself, every
//!   continuous model's internals included.
//! - [`DrasiLib::status`] reports the instance's status and
//!   [`DrasiLib::watch`] follows it; there is no event history.
//! - [`DrasiLib::configuration`] returns the accepted configuration and
//!   [`DrasiLib::export_definition`] writes it as a definition;
//!   [`graph::QueryResultSnapshot`] holds a Continuous Query's result rows.
//!
//! ## Observability
//!
//! [`DrasiLibBuilder::build`] installs the process-wide default logging
//! service ([`init_default_subscriber`]), which captures each component's
//! logs. A host with its own `tracing` subscriber composes a
//! [`ComponentLogRuntime`] instead and passes it to
//! [`DrasiLibBuilder::with_component_logging`]. [`DrasiLib::logs`] streams
//! a component's captured logs. Traces and metrics are configured
//! separately with [`DrasiLibBuilder::with_telemetry`];
//! [`DrasiLib::progress_metrics`] and [`DrasiLib::component_metrics`] read
//! query metrics.
//!
//! ## Selecting components
//!
//! The operations on one component take its name: the exact current name. A
//! name whose text looks like a UUID is still a name; these methods never
//! parse or fall back to an identity.
//!
//! ```no_run
//! # use drasi_lib::DrasiLib;
//! # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
//! core.start_component("my-source").await?;
//! let state = core.component("my-query").await?.state;
//! println!("my-query is {state:?}");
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

pub mod state_stores;

pub mod status;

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

/// A component's role, as events, logs and the graph view report it.
pub use drasi_contracts::ComponentRole;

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
    AssignedContinuousModelConfig, AssignedQueryConfig, ContinuousModelConfig,
    ContinuousModelEntry, ContinuousModelRuntime, DrasiLibConfig, QueryConfig, QueryInputConfig,
    QueryLanguage, QueryResultConfig, RuntimeConfig,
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

/// A query's storage selection: a named state store or inline storage.
pub use state_stores::{StateStoreRef, StateStoreSpec};

// ============================================================================
// Builder Types (for fluent configuration)
// ============================================================================

/// The builder of a [`DrasiLib`] instance.
pub use builder::DrasiLibBuilder;

/// The definition entry of a Continuous Query.
pub use builder::Query;

/// What the builder's role methods and the shortcuts take as a component.
pub use builder::IntoEntry;

/// One component of a graph definition, written in code for
/// [`DrasiLibBuilder::with_source`] and the other role methods.
pub use builder::Entry;

/// What a host's registered plugins supply, set at once with
/// [`DrasiLibBuilder::with_plugins`].
pub use builder::PluginSet;

/// Read-only component inspection types derived from the graph's registry publications.
pub use component_graph::{
    ComponentGraphView, ComponentNode, GraphEdge, GraphSnapshot, RelationshipKind,
    SchemaUnavailable,
};
