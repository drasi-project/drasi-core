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
//! | Embed Drasi and declare queries | [`DrasiLib`], [`DrasiLibBuilder`], [`Query`] |
//! | Assemble in-process components | [`graph`]: component traits, component types, ports, resources and graph control |
//! | Exchange data with application code in process | [`application`]: built-in source, reaction and bootstrap provider |
//! | Keep and change the desired configuration | [`management`] |
//! | Read the graph, component state or logs | [`DrasiLib::graph`], [`DrasiLib::component`], [`status`], [`observability`] |
//! | Supply query storage | [`state_stores`] |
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
//! call wins whatever the order of the other calls. [`DrasiLibBuilder::with_source`],
//! [`DrasiLibBuilder::with_continuous_model`] and
//! [`DrasiLibBuilder::with_reaction`] add an entry to the graph definition
//! instead, and [`DrasiLibBuilder::with_state_store`] adds or replaces the
//! provider of one name.
//!
//! DrasiLib has no built-in query evaluator. A graph definition
//! ([`DrasiLibBuilder::with_definition_yaml`]) declares a query as a
//! continuous model of the query plugin's kind, `drasi.continuous-model/query`, which must
//! be registered with [`DrasiLibBuilder::with_component`] or, from a host's
//! plugin registry, with [`DrasiLibBuilder::with_plugins`].
//! A query added with [`DrasiLibBuilder::with_continuous_model`] or
//! [`DrasiLib::add_continuous_model`] is an entry of that kind too, written
//! with [`Query`].
//!
//! [`DrasiLibBuilder::build`] validates the settings, opens the configuration
//! store and accepts the initial components and queries;
//! [`DrasiLib::start`] then starts every component whose lifecycle policy has
//! auto-start. [`DrasiLib::stop`] stops them and allows a later start;
//! [`DrasiLib::shutdown`] releases the instance for good.
//!
//! ```no_run
//! use drasi_lib::{contract::{Change, Node}, DrasiLib, Entry, Query};
//! use drasi_continuous_model_query::continuous_query::ContinuousQuery;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let core = DrasiLib::builder()
//!     .with_id("my-server")
//!     .with_component::<ContinuousQuery>()
//!     .with_source("orders", Entry::program_input())
//!     .with_continuous_model(
//!         "big-orders",
//!         Query::cypher("MATCH (o:Order) WHERE o.total > 100 RETURN o.total AS total")
//!             .input("orders"),
//!     )
//!     .build()
//!     .await?;
//! core.start().await?;
//! core.settled(core.configuration()?.revision).await?;
//!
//! let order = Node::new("Order", "7").set("total", 150);
//! core.input("orders")?.send(Change::insert(order)).await?;
//! # core.shutdown().await.result?;
//! # Ok(())
//! # }
//! ```
//!
//! ## The graph API
//!
//! [`graph`] holds the runtime's component, resource and query
//! contracts. [`graph::Graph`] runs components without a `DrasiLib` instance.
//!
//! ## An object of the program
//!
//! A program that has built a component itself hands the object over with
//! [`Entry::object`], through [`DrasiLib::add_reaction`] and the other two
//! methods of its form. DrasiLib runs its life from then on, so the program
//! starts, stops and disposes no such object. The graph cannot build it again:
//! when it has failed for good, remove the component and add it again. An
//! instance that holds one gives no export and no snapshot.
//!
//! No configuration store can keep such an object. So an instance whose store
//! is persistent takes one only when the request says
//! [`ending_persistence`](management::ChangeRequest::ending_persistence), and
//! keeps its configuration in memory from then on: the store has it as it was
//! just before, and [`DrasiLib::status`] says which revision that is
//! ([`status::Persistence::Ended`]). A logged graph takes none at all: after a
//! crash DrasiLib must build every component again.
//!
//! ## Managed configuration
//!
//! Every initialized instance keeps its accepted desired configuration in a
//! [`management::ConfigurationStore`]: the instance's private memory store,
//! or the store passed to [`DrasiLibBuilder::with_configuration_store`]. A
//! persistent store restores its definitions when the instance is built.
//! Definitions are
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
//!   through a reaction: a program gets each change with
//!   [`application::on_change`], and the rows as they are now with a results view
//!   ([`DrasiLib::add_results_view`]).
//! - [`DrasiLib::graph`] returns the graph as one picture ([`status::Graph`]): the
//!   components with their ports and slots, the connections and the resources.
//! - [`DrasiLib::status`] reports the instance's status and
//!   [`DrasiLib::watch`] follows it; there is no event history.
//! - [`DrasiLib::configuration`] returns the accepted configuration and
//!   [`DrasiLib::export_definition`] writes it as a definition.
//!
//! ## Observability
//!
//! [`DrasiLibBuilder::build`] installs the process-wide default logging
//! service ([`init_default_subscriber`]), which captures each component's
//! logs. A host with its own `tracing` subscriber composes a
//! [`observability::ComponentLogRuntime`] instead and passes it to
//! [`DrasiLibBuilder::with_component_logging`]. [`DrasiLib::logs`] streams
//! a component's captured logs. Traces and metrics are configured
//! separately with [`DrasiLibBuilder::with_telemetry`];
//! [`DrasiLib::component_metrics`] and [`DrasiLib::progress_metrics`] read what
//! the graph counts at the ports of a component: its place at each input, and
//! each buffer with its readers.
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
//! [`DrasiLib`] operations, the configuration types and builders return
//! [`error::Result`], which carries [`DrasiError`]. Match
//! [`DrasiError::classification`] for the public category and use
//! [`DrasiError::downcast_ref`] for retained typed causes such as
//! [`error::PartialStartError`] or [`error::OperationFailures`]. Graph control
//! and construction ([`graph::GraphControl`], [`graph::Graph`]) return
//! [`graph::GraphError`]. Component traits, the graph services components are
//! written with and the in-process application components return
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
//! cancelling a wait is not completed cleanup. See `drasi_contracts::runtime::workers`,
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

pub mod builder;

#[cfg(feature = "test-support")]
pub mod test_support;

pub mod error;

pub mod application;
/// Graph definitions: one YAML document that describes a whole graph.
pub mod definition;
pub mod graph;
pub mod management;

// ============================================================================
// Public integration modules
// ============================================================================

/// Implementation of the root-exported `DrasiLib`, its per-kind operations
/// and the inspection behind it.
mod lib_core;

mod answer;

/// The settings of an instance, and the names and identities of its components.
pub mod config;

/// Source-data schema discovery types (not configuration schemas).
pub mod schema;

pub mod state_stores;

pub mod status;

/// Processing-time metadata carried with envelopes.
pub use drasi_core_types::profiling;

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

/// A component's role, as logs and the picture of the graph report it.
pub use drasi_contracts::ComponentRole;

/// Captured component log records and their level.
pub use observability::{LogLevel, LogMessage};

pub use observability::init_default_subscriber;

// ============================================================================
// Types shared with plugins
// ============================================================================

/// The ID and the name of a component.
pub use drasi_core_types::{ComponentId, ComponentName};

/// The contract of a component, with its macros.
pub use drasi_contracts::contract;

/// The clock that [`DrasiLibBuilder::with_graph_clock`] takes.
pub use drasi_graph_runner::GraphClock;

// ============================================================================
// Builder Types (for fluent configuration)
// ============================================================================

/// The builder of a [`DrasiLib`] instance.
pub use builder::DrasiLibBuilder;

/// The definition entry of a Continuous Query.
pub use builder::Query;

/// What a component with inputs starts from.
pub use builder::Bootstrap;

/// The one choice for the whole graph, `graph` of a definition, written in code for
/// [`DrasiLibBuilder::with_graph`].
pub use builder::Graph;

/// One component of a graph definition, written in code for
/// [`DrasiLibBuilder::with_source`] and the other role methods.
pub use builder::Entry;

/// The entry of a component whose object the program built itself ([`Entry::object`]).
pub use builder::ObjectEntry;

/// What a host's registered plugins supply, set at once with
/// [`DrasiLibBuilder::with_plugins`].
pub use builder::PluginSet;
