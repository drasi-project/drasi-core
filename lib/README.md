# DrasiLib

[![Crates.io](https://img.shields.io/crates/v/drasi-lib.svg)](https://crates.io/crates/drasi-lib)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](../LICENSE)

DrasiLib is a Rust library that brings [Drasi](https://drasi.io/) change processing into your application as an embedded library. It monitors data sources using **continuous queries** and delivers precise change notifications to reactions — all in-process, with no external infrastructure required.

DrasiLib is part of the [Drasi project](https://github.com/drasi-project), a [CNCF Sandbox](https://www.cncf.io/projects/drasi/) Data Change Processing platform.

**New to the Rust library? Start with the [drasi-lib developer book](docs/developer-guide/README.md).**
Build a Rust inventory application, then develop its queries, processing
pipeline, recovery, deployment, and operations in order. The book includes
a complete file-driven starter project and a retained-output recovery companion.

## How It Works

```
Sources  -->  Continuous Queries  -->  Reactions
  |                 |                     |
Data In       Change Detection       Actions Out
```

1. **Sources** connect to databases, APIs, or streams and model incoming data as a property graph of nodes and relationships.
2. **Continuous Queries** run [Cypher](https://opencypher.org/) or [GQL (ISO/IEC 39075:2024)](https://www.iso.org/standard/76120.html) queries perpetually against that graph. When source data changes, queries detect which results were **added**, **updated** (with before/after), or **deleted**.
3. **Reactions** receive those result changes and take action — send webhooks, write to databases, log alerts, or anything else.

You declare *what changes matter* with a query. DrasiLib handles the rest.

---

## Quick Start

Add to your `Cargo.toml`:

```toml
[dependencies]
drasi-lib = { path = "../drasi-core/lib" }
drasi-host-sdk = { path = "../drasi-core/components/host-sdk" }
drasi-transformer-query = { path = "../drasi-core/components/transformers/query" }
tokio = { version = "1", features = ["full"] }
```

This path assumes your application is beside a matching `drasi-core` checkout.
The APIs in this branch are not necessarily available in published crate versions.
The [development setup](docs/developer-guide/README.md#1-run-your-first-application)
includes a complete application, its dependencies, and the required
toolchain. Non-jq examples do not need jq build tools.
The Host/query dependencies supply the explicitly selected query
implementation; a source-only application or an explicitly composed linked
reference example does not need them.

## ComputationGraph runtime

**ComputationGraph is the only runtime in this branch**, including builds with
`--no-default-features`. It owns running components, keeps failed additions
visible, supports dependency-aware changes and lets independent queries run in
parallel. Sources, queries, transformers and reactions are graph components built
by plugins (see [Plugin Architecture](#plugin-architecture)); there
is no second execution engine.

`QueryBase`, `SequenceDedup` and the old JSON query-output cache have been removed;
there is no compatibility module or second query executor. Snapshot/outbox
response and stream types remain supported. Use the graph-owned construction,
result and recovery APIs described below.

**Queries require an explicitly registered query factory.** Supply it
with `DrasiLibBuilder::with_query_factory`, or register it once on an existing
instance with `DrasiLib::register_query_factory`. Empty/source-only instances do
not need query support. An unregistered query fails clearly; the library does
not fall back to another evaluator. The
[query plugin guide](../components/transformers/query/README.md#registering-the-query-factory)
shows registration of the loaded or statically linked plugin. It supports
memory, persistent atomic and explicitly non-atomic providers and uses the
existing Core evaluator. Non-atomic publication retains its existing weaker
guarantees and recovery markers; it does not turn independent writers into an
atomic transaction.

`start()` reports requested component startup failures through a typed
`PartialStartError` cause. Some independent components may already be running:
inspect their status, then call `stop()` or `shutdown()` before retrying.
Valid declarations waiting for missing dependencies are still accepted.

Start with the guide for your task:

| Guide | What it covers |
|---|---|
| [drasi-lib developer book](docs/developer-guide/README.md) | A linear path from an application through queries, composition, recovery, deployment and operations |
| [Maintainer's guide](docs/computation-graph-maintainers-guide.md) | Runtime ownership, execution and recovery design, ComponentGraph contrasts, and code navigation for engineers changing Drasi |
| [Design](docs/computation-graph-design.md) | How components, execution, ordering, storage and cleanup fit together |
| [Query transformer plugin design](docs/computation-graph-query-transformer-design.md) | Shared implementation, explicit factory integration, remaining parity gaps and no-loss query/bootstrap/recovery gates |
| [Schemas, ports, and pipes](docs/computation-graph-schemas-ports-pipes.md) | A layered explanation of data contracts, connections, pipe choices, guarantees, and limitations |
| [Usage](docs/computation-graph-usage.md) | A runnable example, readiness, results and shutdown |
| [Configuration](docs/computation-graph-configuration.md) | Exact settings, defaults, queue limits, source order and recovery choices |
| [Middleware transformer](docs/computation-graph-middleware.md) | Reuse query middleware in graph-change pipelines without a query |
| [Stateful view transformer](../components/transformers/view/README.md) | Maintain projected datasets with exact retractions, on the shared stateful transformer runtime |
| [Source-time merging](docs/computation-graph-time-merge.md) | Explicit ordering policies and versioned volatile/persistent reconstruction recipes |
| [Plugin SDK services](../components/plugin-sdk/README.md) | Borrowed transactional processing and optional persistent non-query scheduling |
| [Transaction transformer](docs/computation-graph-transactions.md) | Run a linear transformer sequence with one commit and isolated per-step state |
| [Implementation reference](docs/computation-graph-reference.md) | API types, state transitions, custom components, connections and code locations |
| [Runtime architecture review](docs/runtime-architecture.md) | Ownership diagrams, complete type inventory, cardinality matrix, namespace LOC heatmap and repeatable drift review |
| [ComputationGraph remaining work](docs/computation-graph-remaining-work.md) | Single active list of validated issues, investigations, qualification gaps and improvements, including per-plugin source and reaction work, with priorities, scope and completion criteria |
| [Testing](#testing) | Test commands, supported feature configurations and container-backed tests |
| [Managed-query test controls](docs/query-test-control.md) | Opt-in independent physical clocks and actual due-work/output frontiers; no production clock or downstream completion substitution |

From the drasi-core repository root, run a complete in-process example:

```bash
cargo run --locked -p drasi-examples --example graph_runtime
```

Use `DrasiLib::builder()` directly: no engine-selection call is needed or
supported. The [usage guide](docs/computation-graph-usage.md#use-the-library-in-an-application)
shows the dependency setup for this branch. There is no `computation` feature
or runtime-selection switch.

The main behaviour to understand before using it:

- Adding a component accepts its node; it does not prove successful
  initialization or startup. Use a component handle to wait for readiness.
- Valid declarations can wait for missing dependencies. The node explains
  what is missing and starts automatically when prerequisites arrive, subject
  to auto-start settings and explicit stops.
- Components default to arrival-order input merging. Explicit
  `EventTimeAcrossStreams` compares available stream heads while preserving
  each stream's order. A query's inputs share a ranked queue ordered by event
  time and input-declaration rank. Neither waits for unseen events from a
  quiet source.
- Persistent recovery depends on the source, query storage and reaction
  capabilities. Disk indexes alone do not make all output durable.
- Preserve stable storage identities when restarting. Always await shutdown.

[Server configuration](https://github.com/drasi-project/drasi-server/blob/agentofreality-parallel-computation-graph/README.md#execution-engine)
and [test-framework configuration](https://github.com/drasi-project/test-infra/blob/agentofreality-parallel-computation-graph/e2e-test-framework/README.md)
use different settings; their guides show where each setting belongs.

## Secret Stores, Identity and Index Providers

Credentials and persistent storage are **provider plugins**, not DrasiLib
types. A plugin publishes provider factories for secret stores, identity
providers or index providers; the host registers it with the Host SDK's
`PluginRegistry` and constructs named provider instances through
`HostManagementResources::with_provider_instance`. Components reference those
instances (or graph-owned provider recipes) as resources. The
[Host SDK guide](../components/host-sdk/README.md#provider-plugins-secret-stores-identity-providers-and-index-providers)
describes the recipes, and [identity and credentials](../components/host-sdk/README.md#identity-and-credentials)
how components receive credentials.

An index provider instance can also be registered on a DrasiLib instance for
its queries; see [Query Storage](#query-storage).

---

## Initialization Methods

DrasiLib can be initialized in two ways:
1. **Builder Pattern** (Recommended) - Fluent API for programmatic configuration
2. **Config Struct** - Direct configuration for YAML/JSON loading scenarios

---

## Method 1: Builder Pattern (Recommended)

The builder declares the instance's graph components, its queries and the
resources they use.

### Basic Example

```rust,ignore
use drasi_lib::{ComponentName, DrasiLib, Query};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The continuous query plugin, linked statically.
    let query_plugin = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_transformer_query::plugin()?,
    )?;
    // A ComponentBatch with a source named "sensors" and its reactions, built from
    // plugin factories or constructed components (see the developer book).
    let components = my_components()?;

    let core = DrasiLib::builder()
        .with_id("my-app")
        .with_query_factory(query_plugin.query_factory()?)
        .with_components(components)
        .with_query(
            Query::cypher(ComponentName::try_new("high-temp")?)
                .query("MATCH (s:Sensor) WHERE s.temperature > 75 RETURN s.id, s.temperature")
                .from_input_by_name(ComponentName::try_new("sensors")?)
                .build()?,
        )
        .build()
        .await?;

    core.start().await?;

    // Read the current answer, then its changes, without a reaction.
    let results = core
        .subscribe_query_results_by_name(&ComponentName::try_new("high-temp")?)
        .await?;

    // DrasiLib runs until you shut it down
    tokio::signal::ctrl_c().await?;
    drop(results);
    core.shutdown().await?;
    Ok(())
}
```

**What happens when you call `start()`:**

1. Sources begin ingesting data and publishing graph changes.
2. Each query bootstraps (loads initial data), then continuously evaluates against live changes.
3. Reactions and result subscribers receive every add/update/delete.

The [developer book](docs/developer-guide/README.md#1-run-your-first-application)
builds a complete application this way, and
`cargo run -p drasi-examples --example graph_runtime` runs one with an
application source, a query and an application reaction.

---

## Table of Contents

- [ComputationGraph](#computationgraph-runtime)
- [Builder API](#builder-api)
- [Query Builder](#query-builder)
- [Multi-Source Queries and Joins](#multi-source-queries-and-joins)
- [Query Examples (Cypher)](#query-examples-cypher)
- [Runtime Management](#runtime-management)
- [Component Lifecycle Events](#component-lifecycle-events)
- [Component Dependency Graph](#component-dependency-graph)
- [Dispatch Modes](#dispatch-modes)
- [Query Storage](#query-storage)
- [Logging](#logging)
- [Middleware](#middleware)
- [Plugin Architecture](#plugin-architecture)
- [YAML Configuration](#yaml-configuration)
- [Error Handling](#error-handling)
- [Feature Flags](#feature-flags)

---

## Builder API

Create a DrasiLib instance with `DrasiLib::builder()`:

```rust,ignore
let core = DrasiLib::builder()
    .with_id("my-app")                           // Builder default: "drasi-lib"
    .with_query_factory(query_plugin.query_factory()?) // Explicit native query selection
    .with_component_factories(factories)         // Plugin factories for managed components
    .with_components(batch)                      // Graph components and their connections
    .with_query(query_config)                    // Add a query (see Query Builder)
    .with_priority_queue_capacity(50_000)         // Event queue depth (default: 10,000)
    .with_dispatch_buffer_capacity(5_000)         // Channel buffer size (default: 1,000)
    .with_index_provider("rocks", index_provider) // Named query storage
    .build()
    .await?;
```

Components are **owned by DrasiLib**. Declarations built from registered
factories receive UUIDs that DrasiLib assigns; a `ComponentBatch` of
preconstructed objects with their own UUIDs requires
`with_allow_external_component_ids(true)`.

### Builder Method Reference

| Method | Type | Default |
|--------|------|---------|
| `with_id(impl Into<String>)` | Stable instance identity; use distinct IDs for coexisting instances | `"drasi-lib"` (also the config struct's default) |
| `with_telemetry(TelemetryOptions)` | Runtime-only trace/metric collection policy | `Off` |
| `with_component_logging(ComponentLogRuntime)` | Supply host-composed capture instead of automatic setup | Automatic default logging |
| `with_query_factory(Arc<dyn ComponentFactory>)` | Explicit query implementation | None; no fallback |
| `with_component_factories(FactoryRegistry)` | Factories that construct managed components | `FactoryRegistry::standard()` |
| `with_components(ComponentBatch)` | Graph components, resources and connections added at build (chainable) | — |
| `with_component_batch_factory(...)` | A batch built from the identities DrasiLib assigns | — |
| `with_allow_external_component_ids(bool)` | Permit caller-assigned UUIDs and preconstructed objects | `false` |
| `with_query(QueryConfig)` | Query config from `Query` builder | — |
| `with_priority_queue_capacity(usize)` | Default event queue capacity | `10,000` |
| `with_dispatch_buffer_capacity(usize)` | Default channel buffer size | `1,000` |
| `with_index_provider(name, Arc<dyn IndexProvider>)` | Register a named index provider for query storage | — |
| `with_default_index_provider(name, Arc<dyn IndexProvider>)` | Register a provider as the default query storage | In-memory |
| `with_configuration_store(...)` | Persist desired configuration (see [managed configuration](docs/managed-configuration.md)) | Not persisted |
| `build() -> Result<DrasiLib>` | Validate and construct | — |

---

## Query Builder

Use the `Query` builder to create query configurations:

```rust
use drasi_lib::{ComponentName, Query};

let config = Query::cypher(ComponentName::try_new("active-orders")?)
    .query(r#"
        MATCH (o:Order)
        WHERE o.status = 'active' AND o.total > 100
        RETURN o.id, o.customer, o.total
    "#)
    .from_input_by_name(ComponentName::try_new("orders-db")?)
    .build()?;
```

For GQL (ISO 9074:2024 graph query language — not GraphQL):

```rust
let config = Query::gql(ComponentName::try_new("active-orders")?)
    .query("MATCH (o:Order) WHERE o.status = 'active' RETURN o.id, o.total")
    .from_input_by_name(ComponentName::try_new("orders-db")?)
    .build()?;
```

### Query Builder Methods

| Method | Description | Default |
|--------|-------------|---------|
| `query(impl Into<String>)` | Cypher or GQL query string | **Required** |
| `from_input_by_name(ComponentName)` | Consume an upstream component (a source, another query or a transformer) by name | **Required** (at least one input) |
| `from_input_by_id(ComponentId)` | Consume an upstream component by its UUID | — |
| `from_input_port_by_name(ComponentName, PortId)` / `from_input_port_by_id(ComponentId, PortId)` | Consume a named output port of an upstream component | — |
| `from_input_with_pipeline_by_name(ComponentName, Vec<String>)` / `from_input_with_pipeline_by_id(ComponentId, Vec<String>)` | Consume with a named middleware pipeline | — |
| `with_input(QueryInputConfig)` | Add a fully specified input (port, label selectors, pipeline) | — |
| `with_id(ComponentId)` | Choose the query's UUID; requires external component IDs | Assigned by DrasiLib |
| `with_result_label(impl Into<String>)` | Label published result nodes (the output schema is unchanged) | `Result` |
| `auto_start(bool)` | Start with `core.start()` | `true` |
| `enable_bootstrap(bool)` | Load initial data from sources | `true` |
| `with_joins(Vec<QueryJoinConfig>)` | Synthetic joins for multi-source queries | `None` |
| `with_priority_queue_capacity(usize)` | Override instance-level queue capacity | Inherited |
| `with_dispatch_buffer_capacity(usize)` | Override instance-level buffer size | Inherited |
| `with_dispatch_mode(DispatchMode)` | `Channel` (backpressure) or `Broadcast` (fanout) | `Channel` |
| `with_outbox_capacity(usize)` | Number of recent results retained for reaction replay | `1,000` |
| `with_storage_backend(StorageBackendRef)` | A named index provider or inline memory storage for this query | Instance default, otherwise in-memory |
| `with_recovery_policy(RecoveryPolicy)` | Gap-recovery behavior for persistent queries (`Strict` fails on gap, `AutoReset` wipes + re-bootstraps) | `Strict` (via global default) |
| `with_middleware(SourceMiddlewareConfig)` | Add middleware transformation | `[]` |
| `with_bootstrap_provider(ComponentReference)` | Bootstrap only from this local provider, never from the inputs | — |
| `with_bootstrap_timeout_ms(u64)` | How long snapshot and outbox reads wait for bootstrap to finish, in milliseconds | `300000` |
| `build() -> anyhow::Result<QueryConfig>` | Build the configuration | — |

---

## Multi-Source Queries and Joins

A single query can span data from multiple sources. Define **synthetic joins** to tell DrasiLib how to create relationships between elements from different sources:

```rust
use drasi_lib::config::{QueryJoinConfig, QueryJoinKeyConfig};

let config = Query::cypher(ComponentName::try_new("orders-with-customers")?)
    .query(r#"
        MATCH (o:Order)-[:PLACED_BY]->(c:Customer)
        WHERE o.status = 'pending'
        RETURN o.id, c.name, c.email, o.total
    "#)
    .from_input_by_name(ComponentName::try_new("orders-db")?)
    .from_input_by_name(ComponentName::try_new("customers-db")?)
    .with_joins(vec![QueryJoinConfig {
        id: "PLACED_BY".to_string(),
        keys: vec![
            QueryJoinKeyConfig { label: "Order".into(), property: "customer_id".into() },
            QueryJoinKeyConfig { label: "Customer".into(), property: "id".into() },
        ],
    }])
    .build()?;
```

DrasiLib creates `PLACED_BY` relationships whenever `Order.customer_id == Customer.id`, even though the orders and customers come from different databases.

---

## Query Examples (Cypher)

DrasiLib supports a subset of [openCypher](https://opencypher.org/) optimized for continuous evaluation:

**Simple filter:**
```cypher
MATCH (s:Sensor)
WHERE s.temperature > 80
RETURN s.id, s.temperature, s.location
```

**Relationship traversal:**
```cypher
MATCH (e:Employee)-[:WORKS_IN]->(d:Department)
WHERE d.name = 'Engineering'
RETURN e.name, e.title, d.name
```

**Aggregation (results update as underlying data changes):**
```cypher
MATCH (o:Order)
WHERE o.status = 'completed'
RETURN o.region, count(o) AS order_count, sum(o.total) AS revenue
```

**Multi-hop traversal:**
```cypher
MATCH (c:Customer)-[:PLACED]->(o:Order)-[:CONTAINS]->(p:Product)
WHERE p.category = 'electronics' AND o.total > 500
RETURN c.name, o.id, collect(p.name) AS products
```

**Temporal (NULL-based state detection):**
```cypher
MATCH (t:Task)
WHERE t.completed_at IS NULL AND t.created_at < datetime() - duration('P7D')
RETURN t.id, t.title, t.assignee
```

> **Limitation:** `ORDER BY`, `LIMIT`, and `TOP` are not supported in continuous queries.

---

## Runtime Management

Component operations on `DrasiLib` come in pairs. A
`*_by_name(&ComponentName)` method selects a component by its exact current
name; a `*_by_id(&ComponentId)` method selects its immutable UUID. A name whose
text looks like a UUID is still a name; no name method parses, falls back to, or
guesses an identity. The name is resolved once when the operation is admitted,
so a later rename or reuse of that name does not retarget the operation.

### Lifecycle

```rust
core.start().await?;                    // Start sources -> queries -> reactions
core.stop().await?;                     // Stop reactions -> queries -> sources
let running = core.is_running().await;  // Check if running
```

### Adding, Removing, and Updating Components at Runtime

```rust,ignore
use drasi_lib::ComponentName;

let source = ComponentName::try_new("my-source")?;
let query = ComponentName::try_new("my-query")?;
let reaction = ComponentName::try_new("my-reaction")?;

// Add graph components (sources, transformers and reactions) with their
// connections; a component starts immediately when the instance is running
// and its auto_start is true.
core.add_components(batch).await?;
core.add_query(query_config).await?;

// Remove. cleanup = true also erases the component's stored state.
core.remove_source_by_name(&source, /* cleanup */ true).await?;
core.remove_query_by_name(&query).await?;
core.remove_reaction_by_name(&reaction, /* cleanup */ false).await?;

// Update a query. The registered factory assesses the change; the UUID and
// name stay.
core.update_query_by_name(&query, new_query_config).await?;

// Start / stop individual components
core.start_source_by_name(&source).await?;
core.stop_source_by_name(&source).await?;
core.start_query_by_name(&query).await?;
core.stop_query_by_name(&query).await?;
core.start_reaction_by_name(&reaction).await?;
core.stop_reaction_by_name(&reaction).await?;

// Explicit identity access uses a typed ComponentId, not a name.
let source_id = core.component_by_name(&source)?.id().clone();
core.start_source_by_id(&source_id).await?;
```

The `*_reaction_*` operations address reactions: the components that consume query
results. Components declared from registered factories are managed
configuration: change them through the desired configuration
(`desired_configuration`, `apply_desired_state` or `create_managed_component`),
as [managed configuration](docs/managed-configuration.md) describes. A
preconstructed component cannot be updated in place; remove it and add its
replacement.

`stop_query_by_name()` and `stop_query_by_id()` also clean up queries in `Error`,
including failures during startup or bootstrap. They release active
subscriptions and processing tasks before reporting `Stopped`, while preserving
the query configuration and persisted state.
Stopping acknowledges the failure; its details remain in the component events,
and the next start retries the query, including a failed construction. A terminal
construction failure stays in `Error` until the query is updated or removed.
The managed `stop_query_by_*()` command rejects an already stopped query with an
"already stopped" error. In contrast, calling a query runtime's `Query::stop()`
directly is idempotent and returns `Ok(())` when already stopped.
Updating or removing a failed query, and stopping the instance, also release its
active lifecycle resources. Updating a failed query leaves its replacement stopped
until explicitly started.

`stop_source_by_name()` likewise invokes cleanup for sources in `Error`. A source
must release its resources before the stop succeeds. Updating/removing failed
sources and instance shutdown also invoke cleanup. Updating a failed source leaves its replacement stopped. Managed
`stop_source_by_*()` rejects an already stopped source, even if its direct `stop()`
is idempotent.

### Inspecting Components

```rust
use drasi_lib::{AssignedQueryConfig, ComponentName, ComponentStatus, DrasiLibConfig};

let source = ComponentName::try_new("my-source")?;
let query = ComponentName::try_new("my-query")?;
let reaction = ComponentName::try_new("my-reaction")?;

// List components with their UUID, name and current status
let sources = core.list_sources().await?;       // Vec<ComponentListEntry>
let queries = core.list_queries().await?;
let reactions = core.list_reactions().await?;

// Get status of a specific component
let status: ComponentStatus = core.get_source_status_by_name(&source).await?;

// Get detailed info (type, status, configuration metadata)
let info = core.get_source_info_by_name(&source).await?;     // -> SourceRuntime
let info = core.get_query_info_by_name(&query).await?;       // -> QueryRuntime
let info = core.get_reaction_info_by_name(&reaction).await?; // -> ReactionRuntime

// Get current query result set as a JSON snapshot
let results: Vec<serde_json::Value> = core.get_query_results_by_name(&query).await?;

// Use the typed identity variant when a ComponentId is already available
let query_id = core.component_by_name(&query)?.id().clone();
let results = core.get_query_results_by_id(&query_id).await?;

// Get query configuration
let config: AssignedQueryConfig = core.get_query_config_by_name(&query).await?;

// Export full DrasiLib configuration
let config: DrasiLibConfig = core.current_config().await?;
```

Aggregate snapshots use the engine's grouping identity even when a plain
`RETURN` follows an aggregating `WITH`. Changes to numeric grouping identity,
lazy extrema keys, or older contributor-keyed output require explicit complete
reconstruction of affected queries; upgrading does not automatically rekey
persisted state. See
[aggregate result identity and migration boundaries](../docs/aggregate-result-identity.md)
for regression coverage, empty-group semantics, and compatibility limits.

### `ComponentStatus` Values

| Status | Meaning |
|--------|---------|
| `Added` | Registered in the graph but not yet started (initial state) |
| `Starting` | Initialization in progress |
| `Running` | Actively processing |
| `Stopping` | Graceful shutdown in progress |
| `Stopped` | Not running after previously running |
| `Removed` | Removed from the graph |
| `Error` | Failed (check events for details) |
| `Reconfiguring` | Being updated via an `update_*_by_name()` or `update_*_by_id()` method |

---

## Component Lifecycle Events

Every status change is recorded and can be subscribed to in real-time:

```rust
// Subscribe to events for a specific component (returns history + live stream)
let source = ComponentName::try_new("my-source")?;
let (history, mut rx) = core.subscribe_source_events_by_name(&source).await?;
let (history, mut rx) = core
    .subscribe_query_events_by_name(&ComponentName::try_new("my-query")?)
    .await?;
let (history, mut rx) = core
    .subscribe_reaction_events_by_name(&ComponentName::try_new("my-reaction")?)
    .await?;

// Process historical events
for event in &history {
    println!("[{}] {} -> {:?}", event.timestamp, event.component_id, event.status);
}

// Stream live events
while let Ok(event) = rx.recv().await {
    println!("Live: {} -> {:?} ({})",
        event.component_id,
        event.status,
        event.message.as_deref().unwrap_or("")
    );
}

// Subscribe to ALL component events (global broadcast)
let mut rx = core.subscribe_all_component_events();
while let Ok(event) = rx.recv().await {
    // Receives events from every source, query, and reaction
}
```

### `ComponentEvent` Fields

```rust
pub struct ComponentEvent {
    pub component_id: ComponentId,
    pub semantic_kind: ComponentSemanticKind, // Source, Query, Reaction, ...
    pub status: ComponentStatus,
    pub timestamp: DateTime<Utc>,
    pub message: Option<String>,
}
```

---

## Component Dependency Graph

DrasiLib exposes a read-only component view derived from its ComputationGraph
registry. The graph owns component metadata, instances and lifecycle;
the compatibility view is not a second mutable registry.

```
Instance ("my-app")
|-- Owns --> Source: "orders-db"
|              '-- Feeds --> Query: "active-orders"
|-- Owns --> Query: "active-orders"
|              '-- Feeds --> Reaction: "webhook"
'-- Owns --> Reaction: "webhook"
```

### Querying the Graph

```rust
// Full graph snapshot (serializable to JSON via serde)
let snapshot: GraphSnapshot = core.graph().await?;
let json = serde_json::to_string_pretty(&snapshot)?;

let orders_db = ComponentName::try_new("orders-db")?;

// Find what depends on a component
let dependents: Vec<ComponentNode> = core.get_dependents_by_name(&orders_db).await?;

// Find what a component depends on
let deps: Vec<ComponentNode> = core
    .get_dependencies_by_name(&ComponentName::try_new("my-query")?)
    .await?;

// Check if safe to remove (errors if other components depend on it)
core.can_remove_component_by_name(&orders_db).await?;
```

Graph inspection and component inventory, configuration, labels and subscriptions
return `Result`; unavailable state is an error, not an empty result or a panic.

### Relationship Types

| From | Relationship | To |
|------|-------------|-----|
| Source | Feeds | Query |
| Query | Feeds | Reaction |

All relationships are bidirectional (e.g., `Feeds` / `SubscribesTo`). Ownership edges (`Owns` / `OwnedBy`) are created automatically between the instance root and each component.

---

## Dispatch Modes

Configure how query results are routed to result subscribers:

| Mode | Backpressure | Message Loss | Best For |
|------|-------------|--------------|----------|
| **`Channel`** (default) | Yes — slow consumers block producers | None | Reliable delivery, different consumer speeds |
| **`Broadcast`** | No — fast fire-and-forget | Possible if receivers lag | High fanout (many subscribers), uniform speeds |

```rust
use drasi_lib::DispatchMode;

let channel = Query::cypher(ComponentName::try_new("my-query")?)
    .with_dispatch_mode(DispatchMode::Channel)    // Default: dedicated channel per subscriber
    .build()?;

let broadcast = Query::cypher(ComponentName::try_new("my-query")?)
    .with_dispatch_mode(DispatchMode::Broadcast)  // Shared broadcast channel
    .build()?;
```

---

## Query Storage

By default, query indexes are held in memory. For persistent state that
survives restarts, register an **index provider** on the instance and select
it from queries by name. An index provider is a `IndexProvider`:
construct it directly (for example `RocksDbGraphIndexProvider` from
`drasi-index-rocksdb`), or from its provider
plugin as a host does, and pass it to `with_index_provider`. Each query opens
its own namespace of the provider, nested under its instance, so instances
can share one provider.

```rust,ignore
use drasi_index_rocksdb::{
    provider::RocksDbGraphIndexProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::{ComponentName, DrasiLib, Query, StorageBackendRef};
use std::sync::Arc;

let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
let provider = RocksDbGraphIndexProvider::new(
    "/data/drasi-indexes",
    RocksIndexOptions::new(false, false, budget),
);

let core = DrasiLib::builder()
    .with_id("my-app")
    .with_query_factory(query_plugin.query_factory()?) // Same explicit selection as above
    // 1. Register the provider under a name
    .with_index_provider("rocks", Arc::new(provider))
    .with_components(sensors)
    .with_query(
        Query::cypher(ComponentName::try_new("my-query")?)
            .query("MATCH (n:Sensor) RETURN n")
            .from_input_by_name(ComponentName::try_new("sensors")?)
            // 2. Select it for a specific query by name
            .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
            .build()?,
    )
    .build()
    .await?;
```

A host that constructs providers from plugins (`drasi_index_rocksdb::provider::plugin()`
registered in a Host SDK `PluginRegistry`) obtains the instance with
`HostManagementResources::with_provider_instance(name, selector)` and
`index_provider(name)`, then registers it the same way.

A persistent provider publishes a query's output atomically with its input,
so the provider must supply the transaction that proves it; a volatile one
publishes non-atomically. A query naming an unregistered provider fails its
creation with `UnknownIndexProvider`. `with_default_index_provider` makes a
provider the storage of queries without a `storage_backend`.

### `StorageBackendRef` Values

| Value | Notes |
|-------|-------|
| `Named(String)` | An index provider registered on the instance under that name |
| `Inline(StorageBackendSpec::Memory { enable_archive })` | Volatile query-owned memory, optionally keeping the archive index for point-in-time queries |

The provider crates define their own construction options (for RocksDB:
data path, archive on/off, direct I/O, synchronous writes and a shared memory
budget).

Graph components keep their own durable state in the resources their
declarations name (index providers, checkpoint and journal recipes); there is
no instance-wide state store. See the
[plugin SDK services](../components/plugin-sdk/README.md) and the
[Host SDK guide](../components/host-sdk/README.md).

---

## Logging

DrasiLib provides component-aware logging built on [tracing](https://docs.rs/tracing/). Logging is **initialized automatically** when you call `build()` — no manual setup required.

Logging is independent of new tracing/metrics collection. Both new signals
default to `Off`; enabling them never changes the log filter. Automatic setup
installs no metric recorder or exporter. Invalid log directives and conflicts
with an unrelated host subscriber/logger are returned as initialization errors,
not silently ignored.

Control verbosity with `RUST_LOG`:

```bash
RUST_LOG=info cargo run              # Default level
RUST_LOG=debug cargo run             # Verbose
RUST_LOG=drasi_lib=debug cargo run   # Debug only drasi-lib
```

### Ownership and custom hosts

`init_default_subscriber()` explicitly initializes or borrows the same default
service used by library construction. Use it before constructing components if
their constructor-time logs matter. All default library instances share its
owned worker; stopping one instance does not stop another's logging.

For custom setup, `init_component_logging()` or
`ComponentLogRuntime::new(LogPolicy::new("info")?)` creates capture without
installing globals. Compose `logging.layer()` into the host subscriber, configure
the host's `log` bridge, then supply `logging.clone()` to
`DrasiLib::builder().with_component_logging(...)`. Apply formatting/export filters
per layer, not as a global filter that hides component-routing spans.
The [compiled Stockroom example](docs/developer-guide/stockroom/src/main.rs)
demonstrates composition, setup-failure cleanup and awaited application shutdown.

Keep the logging runtime until all its instances have finished. Await
`logging.shutdown(timeout)` to close admission, drain accepted records and join
its worker. Timeout or cancellation retains cleanup ownership so shutdown can
be retried. Default-service shutdown is terminal: its installed global subscriber
cannot be replaced, and subsequent automatic setup returns `LoggingError::Closed`.
`logging.flush()` waits for earlier accepted messages without closing capture.
Full/closed transport losses are exposed by `logging.losses()` and non-recursive,
rate-limited stderr diagnostics. These logs are not a durable audit ledger.

Migration notes:

- `get_or_init_global_registry()` is passive; use a logging initializer when
  setup is intended. Plain library construction still initializes defaults.
- Standalone examples and component integration tests initialize the Drasi
  default service instead of installing a competing `env_logger`. The examples
  use the same INFO/stdout defaults as plain library construction; `RUST_LOG`
  remains the verbosity override. Custom stderr output is demonstrated by
  Stockroom's explicitly composed host.
- `ComponentLogLayer::new` takes a runtime, not a registry. Prefer
  `ComponentLogRuntime::layer()` for the independently filtered layer.
- Log-history removal now returns a result and is ordered after accepted capture
  messages, so queued stop logs do not recreate history that was just removed.
- Plugin log callbacks use log-only policy, never the subscriber's maximum
  span level. Callbacks enforce target/level policy before history admission.
  Span/field directives cannot be reconstructed at that boundary and are
  reported as unsupported; use a static target/level capture policy for
  plugins whose logs cross the plugin boundary.

### Subscribing to Component Logs

```rust
// Returns (recent_history, live_broadcast_receiver)
let (history, mut rx) = core
    .subscribe_source_logs_by_name(&ComponentName::try_new("my-source")?)
    .await?;
let (history, mut rx) = core
    .subscribe_query_logs_by_name(&ComponentName::try_new("my-query")?)
    .await?;
let (history, mut rx) = core
    .subscribe_reaction_logs_by_name(&ComponentName::try_new("my-reaction")?)
    .await?;

for msg in &history {
    println!("[{}] {} {}: {}", msg.timestamp, msg.level, msg.component_id, msg.message);
}
while let Ok(msg) = rx.recv().await {
    println!("[LIVE] {}: {}", msg.component_id, msg.message);
}
```

### `LogMessage` Fields

```rust
pub struct LogMessage {
    pub timestamp: DateTime<Utc>,
    pub level: LogLevel,              // Trace, Debug, Info, Warn, Error
    pub message: String,
    pub instance_id: String,          // DrasiLib instance that owns the component
    pub component_id: ComponentId,    // The component's UUID
    pub semantic_kind: ComponentSemanticKind, // Source, Transformer, Query, Reaction, ...
    pub metadata: Option<LogMetadata>, // Native log details, when supplied
}
```

Standard `log::info!()` and `tracing::info!()` macros both work inside plugin code — logs are automatically routed to the component that spawned the task.

## Telemetry foundations

For a short end-to-end setup, see
[Enable observability in your application](docs/developer-guide/README.md#enable-observability-in-your-application).

`observability` exposes shared catalogue descriptors, `TelemetryProfile`,
`TelemetrySettings`, `TelemetryOptions`, parent-based sampling decisions and
validated metric registration. The existing snapshot-oriented `metrics` module,
inspection APIs and profiler are unchanged.

| Profile | Eligible observations |
|---|---|
| `Off` | No new tracing or metrics; logging remains available |
| `Basic` | Basic catalogue entries |
| `Debug` | Basic plus debug operation detail |
| `Persistence` | Basic plus supported persistence entries |

Enabled profiles instrument the owning graph's actual operation boundaries:

| Detail | Supported spans |
|---|---|
| Basic | Source publication, transformer/query processing, single/batch reaction handling, bootstrap, scheduled/replay attempts, start/stop/reconfigure, and control requests |
| Debug | Query input/output preparation and finalization, inner evaluation, query-owned commits, pipe acceptance, output confirmation, and supported acknowledgements |

Publication excludes idle `next()` waiting; batch handling excludes collection.
Processing excludes later forwarding, confirmation, and acknowledgement. Reaction
completion stays `accepted` or `handled` according to its declared contract.
Query input processing and input-driven continuations use `query.process`;
transformers use `transformer.process`, and bounded service work retains
`component.process`.
`query.evaluate` measures the evaluator-only boundary, not the full query
callback. Query and transformer processing were previously named `component.process`:
update span-name filters and saved searches accordingly. Component identities, causal
parentage, timing boundaries and metric names/labels are unchanged.
Debug output confirmation similarly uses `query.confirm_outputs` or
`transformer.confirm_outputs`, with `component.confirm_outputs` retained for
unclassified components. Update filters that used the generic confirmation name.
This is the producing component's hook after outgoing acceptance, not proof
that downstream reactions have completed. The metric operation label remains
`confirm_outputs`.
Graph-owned operation spans for components constructed from a registered
factory specification also include `implementation`, the host-assigned
implementation name (for example `drasi.standard/arithmetic`). Directly
constructed components without a registered factory identity omit it; no type
is guessed from an instance ID or payload. This is a trace attribute, not a
metric label or part of the span name.
Output-only replay does not imply another evaluation. `component.scheduled`
starts only for an actual bounded future-queue, input-replay or output-replay unit;
idle wakeups and final empty drain probes have no processing trace. Scheduled
attempts use new roots, never a stored historical event parent. Real replay
bookkeeping commits can still have debug spans.

For actual query input processing, Debug adds bounded `query.prepare_input`,
`query.prepare_output` and `query.finalize` measurement windows around progress/
checkpoint validation and decoding, result projection/serialization/staging,
and post-commit cache/watermark/profiling publication respectively. They include
elapsed async waits, not just CPU work. No per-row spans or additional metric
instruments are introduced; Basic/Off/Persistence do not collect these phases.
They preserve the caller's execution context, so live output and downstream
handling remain causally parented to the processing/scheduled attempt, not its
last detail span. Unsampled parents are not overridden, and phase detail does
not create unrelated root traces when no operation context is available.

These phases do not exhaustively account for `query.process`: Core transaction
gating/session begin, result/transaction orchestration, scheduling, and
instrumentation/export/boundary overhead can remain between named spans.
Preparation/finalization can contain their own bookkeeping commit in duplicate
or non-atomic paths; do not sum overlapping child durations or interpret a
residual as CPU time. Existing evaluation/commit meanings and metric ownership
are unchanged. Output-only replay and empty wakeup probes are not reclassified
as fresh input processing.

`query.bootstrap` is one aggregate root linked to its initiating start operation.
It includes awaited initialization and completion, with bounded
`bootstrap.snapshot` detail and aggregate counts, not a span per snapshot row.
Restart/rebootstrap suppresses per-row evaluator and commit detail too. Tracing
does not change startup readiness or cancellation-safe provider cleanup.

The common component instruments count operation attempts, successfully processed
input envelopes, and validated output envelopes before fan-out. Source dispatch
counts successful publication attempts accepted by all bound destinations.
Successful idempotent admission retries are publication attempts but do not
produce new envelopes or physical queue entries. Call durations use local
monotonic clocks and record success, error or cancellation independently of
tracing. The `up` gauge follows lifecycle/readiness, not idle or backpressure.

Queue observations use one graph-scoped identity per physical owner, including
shared ranked queues and multicast. Volatile depth describes queued deliveries;
QoS/retained depth describes unique retained records still owed to at least one
non-retired consumer, including delivered-but-unacknowledged work. Completed
retained history is excluded. Disconnection does not retire an obligation.
Only confirmed durable mutations update these observations; page-cache movement,
staging and receipt lookups do not. Blocking counts once per waiting attempt;
drops exclude eviction of already completed history. Queue gauges reset when
their binding ends, and counters retain their stable host series.
Custom providers may expose `PipeControl::observations()`; custom retained stores
may expose `RetainedEnvelopeStore::observations()`. Unsupported capabilities
remain absent, not fabricated zeros. Existing pipe inspection snapshots retain
their original semantics.

Query metrics use the host-owned recorder, even without tracing, sampling, or
the optional OpenTelemetry adapter. Like every component metric they name the
query through the host-appended `component_id` label:

| Instrument | Meaning |
|---|---|
| `drasi.query.events_processed{phase}` | Completed, nonduplicate data input envelopes, not source changes or timer notifications |
| `drasi.query.results_emitted{change_kind}` | Newly published add/update/delete result-row changes before fan-out, not replayed envelopes |
| `drasi.query.engine.duration{phase}` | Seconds per actual evaluation attempt, including failure/cancellation, excluding preparation, hooks, commit, and forwarding |

`phase` is `bootstrap` or `steady`. Bootstrap records successful snapshot inputs
and actual evaluation, but loading the live view does not emit result-stream
rows. It retains aggregate tracing without per-row spans. Scheduled evaluation
records engine time and new results, but no new data input. Prepared input replay
uses the normal nonduplicate path; output-only replay records no new query input,
evaluation, or computed results. These are process-local observations, not
durable exactly-once totals.

The Persistence profile additionally exposes:

- `drasi.query.commit.duration{phase,outcome}`: real query-owned commit
  attempts in seconds, including actual bootstrap/replay bookkeeping commits.
- `drasi.query.outbox.entries` and `drasi.query.live_results`:
  known framework retention/cardinality, including in-memory providers, not disk
  or storage-engine statistics. Removed bindings clear previously known gauges.
A recorder may retain the last series after observations stop. Existing
query snapshots and profiling metadata remain available with telemetry Off.
Application-channel forwarding is a local boundary, not application-consumer
completion.

Bounded service work records common calls/durations/errors at the
worker. Once that component uses work observations, its service `run` lifetime
is not an additional owner of propagated processing errors. Checkpoint write
failures are observed separately as storage errors. Idle service loops do not
create work samples.

Metric callbacks and completed-span/log collection use the separately
negotiated shared telemetry family. `require_plugin_metrics()` checks the actual
plugin capability at construction. Exporters remain host-owned; none is installed
automatically. Opaque workers do not gain internal metrics merely
from host wrappers.

### Opt-in handled-branch latency

Add `.with_handled_branch_latency(HandledBranchLimits::default())` to
`TelemetrySettings` and supply the existing host-owned metric registration context.
This explicitly enables `drasi.pipeline.end_to_end.duration`; every profile still
leaves it off by default, and metric exclusions/disablement take precedence.
Tracing, OTel and sampling are independent.

One sample is the elapsed monotonic time from a fresh envelope's framework source
publication/admission entry to successful handling of one complete query-output
envelope at one reaction. Source polling and upstream event age are excluded; graph
queueing, query processing/commit, batching and effect work are included. Each
fan-out reaction and each distinct query output completes independently. `phase` is
`steady`; bootstrap, scheduled-only and reconstructed replay without a valid
original timing owner produce no sample. Metric labels never contain timing
tokens, generations, event/trace IDs or row ordinals.

Failed, dropped, partially handled and acceptance-only branches do not record a
success. A live retry keeps the original start; successful completion records
once before later checkpoint/acknowledgement work. Split worker batches retain
stable original non-Noop row ordinals. Query-results outlets and
application-channel forwarding are not terminal handling. Graph forwarding reactions
must override `observes_handled_branch_latency()` to return false; this does not
change their existing delivery contract, counters or trace topology.

Tracking has finite per-graph origin/lease/branch and byte budgets, with no
age-based expiry or eviction of admitted work. Default limits are 16,384
accounting records and 8 MiB of record/key/row data; allocator/map overhead is
additionally count-bounded, not included in that byte count. Capacity loss omits
new timing, not business data, and seals new branch admission for that origin
without discarding its admitted branches. Final live ownership releases timing
and retry receipts; completed QoS history retains no timing owner.

`GraphTelemetry::handled_branch_diagnostics()` exposes current charges,
completion/rejection counts and coverage gaps without traces or an exporter.
The histogram describes successful tracked branches, not upstream latency,
all-branches completion, durable exactly-once totals, or an unbiased distribution
when coverage is lost. Propagation requires the V3 capability; older
plugins remain supported with an explicit timing propagation gap. A terminal
handled callback can still be timed at the host boundary.

Use `TelemetrySettings::new(profile).with_metrics(false)` for tracing-only
policy, or `.with_tracing(false)` for metrics-only policy. Metric exclusions are
literal substrings, not globs; an empty substring excludes all metrics. Trace
sampling never samples metrics. A child inherits its parent's decision; a new
root consults the configured policy once. Sampling ratios must be finite and
within `[0, 1]`.

With `otel-context`, compose `TelemetrySampler(host_root_sampler)` into the host
tracer provider and supply `OpenTelemetryContextAdapter`. The wrapper inherits
parent decisions and applies configured Never/Ratio policies to new roots.
An incompatible host sampler is reported explicitly rather than silently
ignoring a requested root policy. No provider/subscriber is installed for you.

Batch handling uses a child when all callback inputs have the same valid context;
otherwise it uses an explicit root linked to distinct contextual inputs. Mixed
contextual/context-free inputs and different parents in one trace use links too.
Links, identity and `links_truncated` are supplied before sampling; unsampled
batch context still reaches static/callbacks. `with_trace_link_limits`
accepts positive count/encoded-byte budgets (defaults: 128 links, 64 KiB).
Configure these no larger than the host adapter/processor/exporter limits.
Link truncation never changes the handler's inputs.

The host creates one `MetricRegistrationContext` per supplied
`Arc<dyn metrics::Recorder + Send + Sync>` and clones it into all graphs and
static SDK integrations targeting that recorder. Pass it through
`TelemetryOptions::with_metric_context(...)` before components register/cache
handles. No global installation is required when the recorder is supplied.
Do not construct independent contexts to bypass cross-instance conflicts.
Cached no-op handles are not rebound when a recorder is installed later.

Registration is atomic across callers: the same emitted name must retain its
type, unit and label schema. Label order is normalized; different permitted
identity values form distinct series. Disabled/excluded registrations consume
no state and do not call the recorder. Contexts for different recorders are
independent. Definitions are retained for the recorder's lifetime, not evicted
on component replacement.

`RegistrationLimits::default()` permits 256 name bytes, 1,024 description bytes,
16 labels (including identity), 64 bytes per label key, 1,024 bytes per label
value, 1,024 instrument definitions and 16,384 distinct series per context.
Limits must be positive; exhaustion and invalid enabled registrations return
typed errors. Every catalogue metric has a UCUM unit (`MetricUnit::as_str`):
counts name what they count with an OpenTelemetry annotation (`{envelope}`,
`{change}`, `{row}`, `{event}` ...), durations are `s`, and `1` is only for
boolean and info gauges. The `metrics` facade has no annotated units, so the
recorder is described with `Unit::Count` (counts and `1`) or `Unit::Seconds`;
an exporter that writes units reads the annotated unit from
`MetricRegistrationState::unit(name)` or from the registration its
`MetricRegistrationGuard` receives. Generation, trace IDs, sequences and raw
errors are not metric labels.

Library graphs use the library instance ID. Direct graphs with either signal
enabled require `TelemetryOptions::with_instance_id(...)`; construction with
telemetry off stays passive. Hosts own namespace uniqueness. Policies,
registration contexts and logging bindings are runtime-only and never enter
graph definitions, business payloads or replay hashes. Factories receive the
actual owning graph's policy/scope through `ConstructionContext::telemetry()`,
including additions and replacements; a temporary assembly graph is not the
owner.

Resource-only telemetry bindings derive stable UUID identities in a dedicated
namespace from their resource IDs, scoped by the actual instance and graph.
These transport identities do not create graph nodes or synthetic component
measurements, and their lifetime remains owned by the resource.

## Portable execution context

### Shared telemetry

Supply a host-owned `PluginSpanCollector` using
`TelemetryOptions::with_plugin_span_collector(...)` to collect internal
spans. Collection is bounded and nonblocking at submission; metrics do not use
its queue. Logs still use `ComponentLogRuntime`, independently of
tracing and sampling. Log records preserve original timestamps, target,
safe fields and optional trace context in `LogMessage::metadata`. Existing
constructors and old serialized log fields remain available; Rust callers using
`LogMessage` struct literals must initialize the new optional field.

With `otel-context`, wrap a host processor in `OpenTelemetrySpanProcessor`,
compose a clone and its `sampler()` into the host tracer provider, and supply
another clone to `PluginSpanCollector::new`. Both paths share the processor and
resource; IDs, parentage and timestamps are not recreated as new spans.
Use bounded batch processors/exporters for production. After stopping producers,
await collector shutdown and logging drain before shutting down the provider.
Stopping an instance does not shut down a collector shared with another instance.

The optional adapter is aligned with OpenTelemetry API/SDK 0.33.1 and
`tracing-opentelemetry` 0.34.0 for the Server OBS-01 compatibility baseline.
Exporter construction remains host-owned and is not enabled by this feature.
Rebuild context/telemetry fixtures after dependency or SDK changes;
existing shared libraries are not rebuilt by a host's path dependencies.

Component factories use `ConstructionContext::plugin_metrics(kind)` to cache a
`ScopedMetricEmitter`. Plugin SDK factories use that same emitter API through
their negotiated binding. Counters accumulate across replacement, including
generation-local `absolute()` reports; custom gauges reset and old handles are
fenced. `require_plugin_metrics()` is validated against the actual plugin
capability before construction. See the [plugin SDK guide](../components/plugin-sdk/README.md#telemetry-registration-foundations)
for API and compatibility details.

For a runnable HTTP source -> arithmetic transformer -> query -> handled
callback trace, see the [observability demonstration](examples/observability/README.md).
The current demo statically registers plugin SDK components and includes a live
metrics/correlated-log dashboard, local Jaeger, and an exact trace-shape verifier.
PostgreSQL CDC is a separate optional scenario. `TRACE_SAMPLING=never`
demonstrates metrics/logging independently of sampled traces.

Execution context is transient metadata accompanying work, not the envelope's
persisted `ProcessingContext`/annotations. It holds an optional sending trace ID,
span ID, flags and bounded W3C trace state. Unsampled contexts remain valid.
No live span, arbitrary baggage, transaction, acknowledgement or timing token
travels in the carrier.

The runtime restores the receiving component's execution/logging scope on every
poll and transports context through inputs, outputs, pipes, batches and admission.
Bounded live sidecars preserve journal context across page-cache eviction.
Persistent reconstruction has no historical execution context. Event codecs,
query results, receipt digests and acknowledgement semantics are unchanged.
Default logging and existing metrics behavior are unchanged too.

Use `TelemetryOptions::with_context_adapter(...)` to supply a host-owned
`TraceContextAdapter`. `require_distributed_tracing()` validates that an adapter
is present and requires context capability where components are
bound. The optional `otel-context` feature supplies `OpenTelemetryContextAdapter`;
the host composes its `tracing-opentelemetry` layer with context activation enabled
and owns collection/export/shutdown. No helper installs a subscriber or exporter.
An adapter alone does not enable a collection profile or span collection.
Graph-owned operation spans are emitted once on the host for statically linked and loaded
plugins; component-authored children still require their own local tracing
integration, and production transport of completed spans is separate.

`ExecutionScope::capture()` captures local execution bindings for explicitly
spawned work. The shared `spawn_owned_component_worker` helper keeps those
bindings but clears the startup operation's parent for a long-lived worker.
Use `spawn_owned_scoped_worker` for short child work such as one snapshot, or
`spawn_owned_scoped_blocking_worker` for its blocking equivalent. The original
ownership-only helpers remain available and do not implicitly capture context.
For a queue, retain each item's `ExecutionContext`, then use the receiving scope's
`with_context(...)`. An explicitly empty scope clears inherited context.
The component identity is the actual runtime construction/logging identity:
a DrasiLib instance uses its instance ID, while a standalone graph's execution
scope remains its graph ID. A separate configured telemetry namespace does not
rename existing component log keys.

Query result receivers have transient `ChangeMessage<T>` sidecars. Use
`recv_message` in workers; payload-only convenience methods intentionally
discard context.
Persisted replay has an empty historical context, while replay-then-live
receivers preserve subsequent live sidecars. No event/WAL/checkpoint format
or receipt digest contains this metadata.

Services can use `WorkerTelemetry::capture().service_work` for a bounded unit; do not instrument a status watcher or the whole service
lifetime as processing. Scope futures per poll and blocking closures with
`ExecutionScope::in_scope`; never hold an entered guard across an await.

For one bounded blocking snapshot operation, preserve its context while keeping
the join handle in the existing owner:

```rust,ignore
drasi_lib::workers::spawn_owned_scoped_blocking_worker(
    &snapshot_worker,
    move || read_snapshot(),
).await?;
```

Providers that start snapshot work during preparation can use
`BootstrapTrace::current()` and call `start()` immediately before that actual
initialization, then scope the work with its returned context. Calling this for
replay-only preparation would create a false bootstrap trace. The
`SubscriberBootstrapProvider::bind_bootstrap_trace` hook passes the same lazy
run to subscription-owned initialization; it is host-local, not an ABI frame.

### Rust API migration

- `InputEnvelope` and `OutputEnvelope` now have `execution_context`. Prefer
  `new(port, envelope)` and `with_execution_context(...)` to two-field literals.
- Constructors are context-free. Forward an input's context explicitly, or use
  `OutputEnvelope::with_current_context()` inside a restored producing scope.
  Graph-owned processing fills a missing output context from that actual
  producing operation, not a later unrelated caller. Replay explicitly creates
  a fresh attempt context rather than borrowing a historical input parent.
  A graph-owned source publication can explicitly create and carry its own
  operation context; that does not reconstruct historical traces.
- `EnvelopeSender` implementors must implement `send_message(EnvelopeMessage)`.
  `send`/`send_batch` remain context-free conveniences; `send_messages` preserves
  context through accepted-prefix failures and unattempted suffixes.
- `Delivery::into_parts()` returns `(envelope, execution_context, acknowledgement)`.
  Failure ownership includes the carrier; dropping it is not an acknowledgement.
- Custom `RetainedEnvelopeStore` implementations must implement `append_message`
  and return context in `StoredEnvelope`, retaining it only in bounded live state.
  Never change persisted event bytes to carry it.
- `SourceAdmission::admit` captures the current execution context at publication;
  `admit_message` accepts an explicit carrier. Retry identity remains event-only.

Context transport uses a negotiated extension, not appended fields in
frozen vtables. Missing required capabilities fail explicitly. Negotiated
telemetry V2 supports completed spans, logs, and scoped metric callbacks
with host-owned collection and export.

---

## Middleware

Middleware transforms data between sources and queries. DrasiLib has no
middleware features: the query plugin (`drasi-transformer-query`)
owns the middleware implementations a query can use, and each middleware is a
feature of that plugin.

```toml
[dependencies]
drasi-transformer-query = { path = "../drasi-core/components/transformers/query", features = ["middleware-jq"] }
```

### Available Middleware

| Query plugin feature | Kind | Description |
|---------|------|-------------|
| `middleware-map` (default) | Transform | Map properties using JSONPath selectors |
| `middleware-promote` (default) | Transform | Copy nested values to top-level properties |
| `middleware-relabel` (default) | Transform | Rename element labels |
| `middleware-decoder` (default) | Transform | Decode base64, base64url, hex, URL-encoded or JSON-escaped strings |
| `middleware-parse-json` (default) | Transform | Parse JSON strings into structured objects |
| `middleware-unwind` (default) | Transform | Expand arrays into separate graph elements |
| `middleware-jq` | Transform | Apply jq expressions to incoming data |

Hosts that construct graph middleware components themselves (for example the
host-sdk `HostManagementResources` or the transactional transformer registry)
take the registry from the plugin:
`drasi_transformer_query::default_middleware_registry()`.

> **Note:** `middleware-jq` links against the system jq library
> (macOS: `brew install jq` / Ubuntu: `sudo apt-get install libjq-dev`).
> To compile jq from source instead, also enable `drasi-middleware`'s
> `bundled-jq` feature, which requires build tools:
> macOS: `brew install autoconf automake libtool` /
> Ubuntu: `sudo apt-get install autoconf automake libtool flex bison`

### Configuring Middleware on a Query

```rust
use drasi_core::models::SourceMiddlewareConfig;
use drasi_lib::{ComponentName, Query};
use serde_json::json;

let config = Query::cypher(ComponentName::try_new("my-query")?)
    .query("MATCH (n:Device) RETURN n")
    .from_input_by_name(ComponentName::try_new("iot-source")?)
    .with_middleware(SourceMiddlewareConfig {
        kind: "promote".into(),
        name: "extract-location".into(),
        config: serde_json::from_value(json!({
            "mappings": [
                {"path": "$.metadata.location", "target_name": "location"}
            ]
        }))?,
    })
    .build()?;
```

---

## Plugin Architecture

Sources, transformers (including the continuous query), reactions, bootstrap
providers and secret-store, identity and index providers are **computation
plugins**. A plugin publishes factories with
[`drasi-plugin-sdk`](../components/plugin-sdk/README.md);
a host loads it as a shared library or links it statically
(`PluginLibrary::from_definition`) through the
[Host SDK](../components/host-sdk/README.md). Plugins in this repository are in
the [`components`](../components/PLUGINS.md) type folders,
with guides for writing [sources](../components/sources/SOURCE-GUIDE.md),
[transformers](../components/transformers/TRANSFORMER-GUIDE.md),
[reactions](../components/reactions/REACTION-GUIDE.md) and
[bootstrap providers](../components/bootstrap/BOOTSTRAP-PROVIDER-GUIDE.md).
Built-in application components are described in
[application components](docs/application-components.md).

### Dynamic Plugin Loading

When using cdylib plugins (shared libraries), the Host SDK's plugin loader discovers and loads them from a configured directory:

- Plugins are matched by glob patterns; the defaults (`libdrasi_*` / `drasi_*`) discover every plugin type, so new types are picked up automatically
- Only cdylib shared libraries are loaded: `.dylib` (macOS), `.so` (Linux), `.dll` (Windows)
- Non-cdylib Cargo artifacts (`.rlib`, `.rmeta`, `.d`) that may exist alongside the cdylib are silently ignored
- Each plugin must have exactly one cdylib file; if multiple cdylib extensions exist for the same base name, the loader reports an ambiguity error

### Reaction Recovery

Recovery combines a saved delivery position with retained query results. With
persistent query output and a reaction that saves progress only after handling,
restart can redeliver unconfirmed results: this is **at-least-once**, not
exactly-once delivery. Retention gaps follow the configured recovery policy.

```
Query -> Outbox -> Delivery -> Reaction handler -> External effect
           ^                                      |
           | replay after saved position          | success
           +------------- Consumer progress <-----+
```

1. Each query retains its recent results in an **outbox** (configurable via `with_outbox_capacity`).
2. A reaction records its **consumer progress** after successful handling, not merely after admission. The saved position includes the query configuration/output identity.
3. On restart, the runtime replays missed results from the outbox starting after that position.
4. If the position falls behind the outbox (gap), the query's recovery policy and the reaction's declared recovery decide what happens.

The [Host SDK guide](../components/host-sdk/README.md#consumer-completion)
describes consumer completion and
[handled input progress and position policy](../components/host-sdk/README.md#handled-input-progress-and-position-policy);
the [reaction guide](../components/reactions/REACTION-GUIDE.md)
how a reaction declares its recovery.

### Query Outbox Configuration

The outbox is a bounded ring buffer on the query side:

```rust
let query = Query::cypher(ComponentName::try_new("q1")?)
    .query("MATCH (n:Sensor) RETURN n.id, n.value")
    .from_input_by_name(ComponentName::try_new("sensors")?)
    .with_outbox_capacity(5000)   // retain last 5000 results (default: 1000)
    .build()?;
```

If a reaction's saved position is older than the oldest outbox entry, that's a **gap** — and the recovery policy activates.

### Persisted Outbox Compatibility

Retained query output uses the ComputationGraph binary envelope codec, which
writes named-field MessagePack. Omitted optional fields, such as
`Update.grouping_keys`, therefore cannot shift later values.

ComputationGraph does not read outbox records written by the earlier runtime.
A retained record that cannot be decoded makes query recovery report an
inconsistent history; it is not dropped or reconstructed. Under `Strict` the
query fails visibly. `AutoReset`, with a declared bootstrap provider, rebuilds
the output **and** the indexes and checkpoints. Clearing only the outbox is not
a safe migration.

### Result Format

Result subscribers receive `QueryResult` values containing a `query_id`, a per-query
`sequence`, a `timestamp`, metadata, optional profiling and an ordered
`Vec<ResultDiff>`. Each change is one of:

| Variant | Data |
|---|---|
| `Add` / `Delete` | `data`, `row_signature` |
| `Update` | `data`, `before`, `after`, optional `grouping_keys`, `row_signature` |
| `Aggregation` | optional `before`, `after`, `row_signature` |
| `Noop` | No row change |

Reactions receive the same changes as graph envelopes, decoded with
`QueryChangeCodec`; the [application reaction](docs/application-components.md#application-reaction)
shows a handler. Results are changes to rows, not just plain JSON rows.

---

## YAML Configuration

Queries can be defined in YAML and loaded at startup. Graph components are
declared programmatically or through [managed configuration](docs/managed-configuration.md).

```yaml
id: my-app
priorityQueueCapacity: 50000
dispatchBufferCapacity: 5000

queries:
  - name: high-temp-alerts
    query: |
      MATCH (s:Sensor)
      WHERE s.temperature > 75
      RETURN s.id, s.temperature, s.location
    queryLanguage: cypher
    inputs:
      - sensors
    autoStart: true
    enableBootstrap: true

  - name: cross-source
    query: |
      MATCH (o:Order)-[:PLACED_BY]->(c:Customer)
      WHERE o.status = 'pending'
      RETURN o.id, c.email, o.total
    inputs:
      - orders
      - customers
    joins:
      - id: PLACED_BY
        keys:
          - label: Order
            property: customer_id
          - label: Customer
            property: id
```

### Loading YAML

Inside an async function, with the selected `query_plugin` already
constructed and the application's own component batch:

```rust,ignore
use drasi_lib::{DrasiLib, DrasiLibConfig};

let yaml = std::fs::read_to_string("config.yaml")?;
let config: DrasiLibConfig = yaml_serde::from_str(&yaml)?;
config.validate()?;

let mut builder = DrasiLib::builder()
    .with_id(&config.id)
    .with_query_factory(query_plugin.query_factory()?);
if let Some(capacity) = config.priority_queue_capacity {
    builder = builder.with_priority_queue_capacity(capacity);
}
if let Some(capacity) = config.dispatch_buffer_capacity {
    builder = builder.with_dispatch_buffer_capacity(capacity);
}
for q in &config.queries {
    builder = builder.with_query(q.clone());
}
// A batch with sources named "sensors", "orders" and "customers" and the
// application's reactions.
let core = builder.with_components(components).build().await?;
```

This excerpt uses in-memory indexes. Register the index providers that queries
name in their `storageBackend` with `with_index_provider`; configuration does
not construct providers. The three sources must use the names referenced in
the YAML above. The query factory is supplied explicitly; there is no engine
selector. See the [ComputationGraph configuration reference](docs/computation-graph-configuration.md).

### `DrasiLibConfig` Fields

Keys are camelCase and unknown keys are refused. Durations are milliseconds.

| Field | YAML Key | Type | Default |
|-------|----------|------|---------|
| `id` | `id` | `String` | `drasi-lib` |
| `allow_external_component_ids` | `allowExternalComponentIds` | `bool` | `false` |
| `priority_queue_capacity` | `priorityQueueCapacity` | `Option<usize>` | `10,000` |
| `dispatch_buffer_capacity` | `dispatchBufferCapacity` | `Option<usize>` | `1,000` |
| `activation_timeout_ms` | `activationTimeoutMs` | `Option<u64>` | `300000` |
| `startup_timeout_ms` | `startupTimeoutMs` | `Option<u64>` | `600000` |
| `shutdown_timeout_ms` | `shutdownTimeoutMs` | `Option<u64>` | `60000` |
| `construction_timeout_ms` | `constructionTimeoutMs` | `Option<u64>` | `5000` |
| `resource_construction_timeout_ms` | `resourceConstructionTimeoutMs` | `Option<u64>` | `30000` |
| `cleanup_timeout_ms` | `cleanupTimeoutMs` | `Option<u64>` | `5000` |
| `feedback_shutdown` | `feedbackShutdown` | `bool` | `false` |
| `queries` | `queries` | `Vec<QueryConfig>` | `[]` |

### `QueryConfig` Fields

| Field | YAML Key | Type | Default |
|-------|----------|------|---------|
| `name` | `name` | `ComponentName` | **Required** |
| `id` | `id` | `Option<ComponentId>` | Assigned by DrasiLib; a supplied UUID requires `allowExternalComponentIds` |
| `query` | `query` | `String` | **Required** |
| `query_language` | `queryLanguage` | `cypher` or `gql` | `cypher` |
| `inputs` | `inputs` | `Vec<QueryInputConfig>` (a component name or `{component, port, nodes, relations, pipeline}`) | `[]` |
| `result` | `result` | `QueryResultConfig` (`{label}`) | `{}` |
| `middleware` | `middleware` | `Vec<SourceMiddlewareConfig>` | `[]` |
| `auto_start` | `autoStart` | `bool` | `true` |
| `enable_bootstrap` | `enableBootstrap` | `bool` | `true` |
| `joins` | `joins` | `Option<Vec<QueryJoinConfig>>` | `None` |
| `priority_queue_capacity` | `priorityQueueCapacity` | `Option<usize>` | Instance default, otherwise `10,000` |
| `dispatch_buffer_capacity` | `dispatchBufferCapacity` | `Option<usize>` | Instance default, otherwise `1,000` |
| `dispatch_mode` | `dispatchMode` | `Option<DispatchMode>` (`channel` or `broadcast`) | `channel` |
| `storage_backend` | `storageBackend` | `Option<StorageBackendRef>` | Instance default, otherwise in-memory |
| `outbox_capacity` | `outboxCapacity` | `usize` | `1,000` |
| `bootstrap_timeout_ms` | `bootstrapTimeoutMs` | `u64` (milliseconds) | `300000` |
| `recovery_policy` | `recoveryPolicy` | `Option<RecoveryPolicy>` | `strict` (via global default) |
| `bootstrap_provider` | `bootstrapProvider` | `Option<ComponentReference>` | `None` |

---

## Error Handling

All public methods return `drasi_lib::Result<T>`, which wraps `DrasiError`:

```rust
use drasi_lib::{ComponentName, DrasiError};

match core.get_source_status_by_name(&ComponentName::try_new("unknown")?).await {
    Ok(status) => println!("Status: {:?}", status),
    Err(DrasiError::ComponentNotFound { component_type, subject }) => {
        println!("{component_type} {subject} does not exist");
    }
    Err(e) => println!("Unexpected error: {e}"),
}
```

### `DrasiError` Variants

| Variant | When |
|---------|------|
| `ComponentNotFound { component_type, subject }` | Component does not exist; `subject` is the requested name or UUID |
| `AlreadyExists { component_type, subject }` | Duplicate component name or UUID |
| `InvalidConfig { message }` | Configuration validation failed |
| `InvalidState { message }` | Operation not valid in current state |
| `Validation { message }` | Input validation failed |
| `OperationFailed { component_type, subject, operation, reason }` | Runtime operation failed |
| `Internal(anyhow::Error)` | Internal error or a public classification carrying its original cause |

**Cause-preserving errors:** operation, state and configuration conversions now
retain their underlying errors in the existing `Internal` variant. Match
`error.classification()` rather than the outer variant to handle their public
category. Existing enum variants and fields are unchanged; direct pattern matches
still compile, but must adopt this accessor to recognize these wrapped errors.
Simple structured errors, such as an unknown component, remain usable directly.

Use `error.downcast_ref::<T>()` to inspect a graph, provider or worker error instead
of parsing its message. `error::OperationFailures::failures()` exposes every error
from a multi-component operation; `graph::LifecycleReportError` retains
the complete start, stop or reconciliation report. Their standard source chain
follows only the primary failure. `GraphCleanupError::cleanup_error()` keeps
the failed cleanup separate from the original rejection, while its owner remains
available for an explicit cleanup retry. None of these errors implies rollback or
makes retrying an external effect safe.

---

## Feature Flags

No feature is enabled by default.

| Feature | Description |
|---------|-------------|
| `otel-context` | OpenTelemetry integration: `OpenTelemetryContextAdapter`, `OpenTelemetrySpanProcessor` and `TelemetrySampler`; the host owns exporters and shutdown |
| `test-support` | [Managed-query test controls](docs/query-test-control.md): independent per-query clocks and awaited processing frontiers |

Secret stores, identity providers and index providers are provider plugins,
not drasi-lib features; see [Secret Stores, Identity and Index Providers](#secret-stores-identity-and-index-providers).

---

## Testing

From the repository root, with the pinned Rust toolchain, build prerequisites
and a Redis-compatible service available:

```bash
make test
```

This is the primary CI command too: foundational crate tests, shared plugin
preparation, workspace tests and all Host SDK targets, then the doctests. It
runs the tests in parallel with [cargo-nextest](https://nexte.st)
(`cargo install cargo-nextest --locked`), one process per test; the serial
test groups, timeouts and CI retries are in
[`.config/nextest.toml`](../.config/nextest.toml), and `make test-serial` is
the previous serial run. Cargo discovers the tests; no test-name ledger is
required.

For focused library or loaded-plugin development:

```bash
cargo nextest run --locked -p drasi-lib --lib --tests
make build-test-plugins
cargo nextest run --locked -p drasi-host-sdk --test query_plugin
```

The shared preparation script stages matched plugin libraries under Cargo's
`debug/plugins/`, and fixture libraries under `debug/plugins/examples/`.
Do not point tests at the plain `debug/` libraries, which Cargo can rebuild
without entry points. Leave `RUST_LOG` unset for logging assertions.

Supported feature configurations are explicit Cargo commands in
[test.yml](../.github/workflows/test.yml). Container-backed tests are ignored
by default and discovered separately by
[test-integration.yml](../.github/workflows/test-integration.yml).
SQL Server and cross-OS peers require their documented explicit configuration;
default-suite success does not claim they ran. See the
[contributor testing guide](../docs/contributing/contributing-code/contributing-code-tests/).

The cross-platform native FFI and coverage jobs use the shared
[protoc setup action](../.github/actions/setup-protoc/action.yml). Its
[installer](../ci/install_protoc.py) pins protoc 36.2 and each official archive's
SHA-256, verifies the executable's version, and exports its compiler/include
paths. Build-cache keys include the installer pin, so a tool upgrade cannot
silently reuse artifacts generated by an older compiler. Updating the pin
requires matching release digests and the native build/wire matrix on all
supported runners; installer unit tests alone do not qualify that matrix.

Run subprocess crash scenarios through their parent drivers. A passing test is
evidence for the behavior it asserts, not complete replacement, platform or
production-duration qualification. Redis compatibility is not retained-volume
Garnet product recovery; storage selection alone does not prove restart safety.

Coverage CI enables the extra persistent test features and backend targets and
includes Host SDK unit tests. Source coverage does not by itself measure
assertion strength or independently loaded, uninstrumented DLL code.

## Related Projects

- [Drasi documentation](https://drasi.io/)
- [Drasi Platform](https://github.com/drasi-project/drasi-platform) — Kubernetes deployment
- [Drasi Server](https://github.com/drasi-project/drasi-server) — Single-process / Docker deployment
- [Drasi Core](https://github.com/drasi-project/drasi-core) — Continuous query engine (this repo)

## License

Apache License 2.0
