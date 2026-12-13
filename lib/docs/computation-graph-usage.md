# Using ComputationGraph

[Design](computation-graph-design.md) |
[Configuration](computation-graph-configuration.md) |
[Implementation reference](computation-graph-reference.md)

Use this guide to run Drasi sources, queries and reactions with
ComputationGraph. For a custom processing graph without a query, see
[custom graphs](#build-a-custom-graph).

## Run a complete example

From the **drasi-core repository root**:

```bash
cargo run --locked -p drasi-lib --example graph_runtime
```

The [example source](../examples/graph_runtime.rs) is a complete Rust
program. It adds the built-in application source, a query and the application
reaction to DrasiLib's graph, connects their declared ports, inserts one order
and shuts down. It requires no external database.

The output identifies `Graph`, reports one result change, and prints
the current row with `name` equal to `First order`, followed by query metrics.

## Use the library in an application

ComputationGraph is the only runtime; no feature or builder selector chooses an
engine. It remains available with `--no-default-features`. These docs describe
this development branch, not necessarily a published crate with the same version.

For an application beside this checkout, the library dependency can be:

```toml
[dependencies]
drasi-lib = { path = "../drasi-core/lib" }
```

Add the source and reaction plugin crates your application uses, plus
`drasi-host-sdk` and `drasi-transformer-query`. Keep the Drasi dependencies
from the same checkout; the complete example above already does so.

Register the plugins' factories, including the query plugin's, and seed the
instance from a graph definition that declares the sources, the queries
(transformers of the query plugin's kind, `drasi.query/indexed`) and the
reactions, wired by name. This excerpt assumes `factories` (a
`FactoryRegistry` with the plugins registered, for example through
`PluginLibrary::register_factories`) and `resources` (the Host SDK's
`HostManagementResources`, which resolves the stores the definition's
components use) have already been created; the plugin kinds and their
`config` are illustrative. DrasiLib assigns every component's UUID:

```rust,ignore
use drasi_lib::DrasiLib;
use std::sync::Arc;

let drasi = DrasiLib::builder()
    .with_component_factories(factories)
    .with_management_resources(Arc::new(resources))
    .with_definition_yaml(
        r#"
version: 1
sources:
  prices:
    kind: drasi.network/http-source
    config: {host: 0.0.0.0, port: 9000}
transformers:
  all-prices:
    kind: drasi.query/indexed
    inputs: [prices]
    config: {query: "MATCH (p:Price) RETURN p.symbol AS symbol, p.price AS price"}
reactions:
  log:
    kind: drasi.standard/log
    inputs: [all-prices]
"#,
    )
    .build()
    .await?;

drasi.start().await?;
```

A program can instead declare preconstructed components in a
`ComponentBatch` (`with_components`), or build the batch from
DrasiLib-assigned UUIDs (`with_component_batch_factory`); preconstructed
objects with their own UUIDs require `with_allow_external_component_ids(true)`.
`examples/lib/builder/main.rs` registers the HTTP source and log reaction
plugins' factories.

The add, update, remove, status and result APIs use the instance's ComputationGraph.

### Assemble queries from inputs

For a source already owned by the instance graph, bind its actual output
endpoint to the shared query builder:

```rust,ignore
use drasi_lib::{Query, graph::*};

let application = ComponentId::try_new("378f451c-8e3b-435b-9c2a-a91ac4fb1762")?;
let query = ComponentId::derive_owned(&application, "order-names")?;
let source = drasi.component_by_name(&ComponentName::try_new("orders")?)?;
let source_output = Endpoint::new(
    source.id().clone(),
    PortId::try_new("out")?,
);
let batch = drasi.pipeline()?
    .graph_source(source_output)?
    .query(Query::cypher(ComponentName::try_new("order-names")?)
        .query("MATCH (o:Order) RETURN o.name AS name")
        .from_input_by_name(ComponentName::try_new("orders")?)
        .build()?
        .with_assigned_id(query))
    .build()?;
drasi.add_components(batch).await?;
```

This reuses the existing query evaluator, ranked input, indexes, middleware
and scheduling. It does not create a Source-plugin reader, and
query stop, replacement and removal do not own the source. Multiple
queries can bind the same output. The source may be declared later: the required
connection remains visible and resolves through the existing graph controller.
Disabled auto-start and explicit stops remain effective, including when a waiting
query is updated before its source arrives.

Use `query_bootstrap(query_id, provider)` for an explicit application-owned
snapshot. This requires enabled bootstrap and inputs; no snapshot is
invented from the live channel. Explicit Source-plugin `nodes`/`relations`
subscription selectors are rejected on bindings rather than ignored;
normal labels in the query text still work. These inputs use bounded graph
pipes. A durable admitted source instead requires its actual QoS connections,
as shown in the [admission documentation](computation-graph-qos.md).

### Read query results through a reaction

Query results leave DrasiLib only through a reaction: there is no direct
results read or subscription. An application reads them through an
[application reaction](application-components.md#application-reaction). To
start from the query's current answer, declare its constructor with
`application::snapshot_input`: at every start it receives the query's current
contents on its `bootstrap` port, then only the changes they do not cover.

An application reaction receives `QueryResult` messages. Each has a query ID,
a per-query sequence and a list of `ResultDiff` changes. A change is an addition,
update, deletion, aggregation update or no-op; it is not just a JSON row.

For a current view rather than the change stream, use a reaction with a
snapshot input and keep the view in the application. The query's output
metrics remain readable:

```rust,ignore
let query_id = drasi
    .component_by_name(&ComponentName::try_new("order-names")?)?
    .id()
    .clone();
let metrics = drasi.get_query_output_metrics_by_id(&query_id).await?;
```

The [application reaction guide](application-components.md#application-reaction)
shows the exact result shape and the receive APIs. Take its receiver only once;
create separate reactions if you need separate consumers.

Queries assembled with `pipeline()` and an explicitly registered
query factory, or with a supported query-authoring factory recipe, are listed by
`list_queries()` and expose configuration, status, metrics, logs and events
through the query APIs. These readers use the graph-owned query's existing
state; reading does not construct a second evaluator. A stopped query remains
discoverable.

`start_query` and `stop_query` include the query's dedicated subscription
readers and timer source; they do not stop a shared application source or
another query's work.
Pipeline queries also expose `update_query` and `remove_query`. Managed updates
require an explicitly registered factory to assess the proposed change; creation
support alone does not grant update support. DrasiLib retains the accepted plan
and coordinates lifecycle and downstream boundaries. Current Core rejects every
`Rebootstrap` plan, including semantic query changes, rather than resetting data
without a safe snapshot/live handover. Supported state-preserving updates retain
the logical UUID; recreation gives the object a fresh generation.

Ordinary dynamically loaded Source/Reaction ABI 0.19 plugins do not expose managed
update planning. For those or other externally constructed components without an
update-capable factory, explicitly disconnect dependencies, remove the old
component, create the replacement and reconnect using its new UUID. There is no
automatic remove/recreate fallback.

Removal rejects dependent consumers, stops the query's dedicated helpers,
erases its owned processing state and removes unused resource declarations.
Ordinary stop and instance shutdown retain processing state. Custom
components erase their owned state inside `dispose` when its context carries
`StateIntent::Erase` (removal stops the component, then disposes it with that
intent); erasure must be idempotent because a failed dispose is retried.
Arbitrary factory/input rewiring still uses explicit computation operations.
`dispose` also runs at final retirement for shutdown, replacement and partial
initialization failure with `StateIntent::Preserve`, which is not authorization
to delete persistent state.
Neither manual replacement nor an accepted state-preserving update overrides
consumer recovery policy. A strict consumer rejects incompatible progress
rather than silently abandoning it; inspect failed or pending reconciliation.

Factory-created declarations retain their configuration when construction
fails. Wrappers can forward the optional `QueryApi` read capability from
their query implementation; declaring a query role alone does not manufacture
result access.
Source and reaction roles also participate in the per-kind inventory, status,
diagnostics, start/stop and removal APIs. Internal subscription readers and
timer helpers are not extra public Sources. Available configuration is read
from the graph's captured values or factory recipe; an opaque external binding
remains visible and has diagnostics even when its full configuration is
unavailable. Descriptive snapshots include these components, while complete
reconstruction exports retain their definitions exactly once.

## Inspect a problem

Start with the component's status and error, then inspect its instance graph:

```rust,ignore
let query = drasi.component_by_name(&ComponentName::try_new("order-names")?)?;
let status = drasi.get_query_status_by_id(query.id()).await?;
let graph = drasi.inspect_query_graph_by_id(query.id()).await?;
let inventory = drasi.inspect_inventory().await?;
```

The inventory contains the instance's one ComputationGraph, including ordinary
queries and their helpers. `inspect_query_graph_by_id` validates the query
and returns that same graph's inspector; it does not create or expose a private query graph.
Logs and metrics use the DrasiLib APIs. Failure objects may
contain configuration or provider details; do not publish them as sanitized
error messages without checking them.

| Symptom | First thing to check |
|---|---|
| Addition succeeded but nothing runs | Creation/start error, missing source or connection, `auto_start`, then readiness |
| `wait_started()` never completes | Whether startup was requested and whether a required dependency can become ready |
| Persistent query refuses to start | Source replay support, storage capabilities and recovery policy |
| A reaction cannot resume | Available query output history, saved progress and whether the query was reset/recreated |
| Output is slow | Queue waits versus query work versus reaction/application handling; collect profiling separately from throughput measurements |

## Stop and clean up

`stop()` stops processing without deleting the component declarations. Restart
is subject to the component's restart contract. ApplicationSource retains its
input handles and buffered work across stop/start.

Always finish with:

```rust,ignore
drasi.shutdown().await?;
```

Shutdown waits for graph-owned tasks and cleanup. If a shutdown wait is cancelled,
await shutdown again. Do not use dropping the instance as a substitute, including
after a failed startup.

Pausing/resuming selected graph components and applying a previewed change are
advanced operations described in the
[implementation reference](computation-graph-reference.md#changing-a-running-graph).

## Build a custom graph

You can connect sources, transformers and reactions directly; a continuous query is
not mandatory. Components declare input/output ports and the data they accept.
The graph validates the connections before starting them.

Use the [middleware transformer](computation-graph-middleware.md) to run an ordered
sequence of existing middleware on graph changes from one or more components.
It does not require a Continuous Query.

Use a [transaction transformer](computation-graph-transactions.md) when a linear
sequence of participating transformers must commit together. The sequence is
configured inside one component; there are no internal pipes. Ordinary
transformers remain independently usable and are not automatically participants.

From the drasi-core repository root:

```bash
cargo run --locked -p drasi-lib --example graph
cargo run --locked -p drasi-lib --example graph_instance
```

The first [example](../examples/graph.rs) builds direct processing
chains. The second [example](../examples/graph_instance.rs) runs two
queries from one application source within one DrasiLib instance. Stopping
one query leaves the source and the other query running; restarting it consumes
the buffered change. It needs no borrowed Source-plugin host or cross-instance
transport.

A standalone `GraphRun` must be awaited by its caller. Within DrasiLib, submit
component batches to its owned ComputationGraph:

```rust,ignore
use drasi_lib::graph::{ComponentBatch, ComponentName};

let batch = ComponentBatch::builder()
    .source(ComponentName::try_new("orders")?, source)
    .transformer(ComponentName::try_new("enrich")?, transformer)
    .reaction(ComponentName::try_new("audit")?, reaction)
    .bind_stream(source_output, source_stream)
    .bind_stream(transformer_output, transformer_stream)
    .connect(source_to_transformer, input_pipe)
    .connect(transformer_to_reaction, output_pipe)
    .build()?;
let report = drasi.add_components(batch).await?;
```

`with_components(batch)` supplies a batch during instance construction.
`pipeline()` assembles existing source/query/reaction contracts into
a batch. Component IDs share the instance namespace; batches do not define
independent execution owners. Borrowing a source does not transfer ownership
of its start/stop lifecycle.

## Use Server or the test framework

These hosts use different configuration formats; do not interchange their keys:

- [Drasi Server runtime configuration](https://github.com/drasi-project/drasi-server/blob/agentofreality-parallel-computation-graph/README.md#execution-engine)
  uses ComputationGraph for all instances; remove old engine selectors.
- [Embedded test-framework configuration](https://github.com/drasi-project/test-infra/blob/agentofreality-parallel-computation-graph/e2e-test-framework/README.md)
  configures embedded instances without selecting an execution engine.

The [configuration reference](computation-graph-configuration.md) explains which
settings belong to which layer.
