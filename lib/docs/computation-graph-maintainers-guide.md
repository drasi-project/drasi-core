# Maintaining ComputationGraph

This guide is for engineers who change the ComputationGraph implementation in
`drasi-lib` and the contracts it shares with the Host and plugins. It
explains how the runtime is organized, which owner is responsible for each piece
of state and work, and how to make and validate a change without breaking those
ownership rules. It describes this Core checkout and its matching Server
integration. It is a development description, not a claim that every deployment
or plugin is release-qualified.

**ComputationGraph is the only runtime in `drasi-lib`.** Each `DrasiLib`
instance owns one graph. The graph owns the components, the connections between
them, the resources they use, the tasks that run their work and their
lifecycle. Components enter that one graph in three ways:

- **A graph definition**, one YAML document per instance
  (`DrasiLibBuilder::with_definition`, `with_definition_yaml` or
  `with_definition_file`, with `with_parameters` for its parameters), declares
  sources, continuous models, reactions, stores and connections. The
  configuration owner compiles it, and the registered factories build its
  components. A query is a `drasi.continuous-model/query` continuous model.
- **Queries** declared with the `Query` builder or `add_continuous_model` and a
  `QueryConfig` are assembled into a component batch around the registered
  query factory.
- **Graph components** implement the graph contracts directly:
  DrasiLib's built-in application components, in-process components, and
  plugins linked statically or loaded from separately built libraries.

Every query runs as a component of the query plugin, which calls the
shared query evaluator in `drasi-core`. DrasiLib has no query evaluator of its
own, no second executor, no per-query graph and no fallback engine. Results
leave the graph only through reactions.

Two meanings of "graph" matter here. The **ComputationGraph** is the runtime
topology of components and connections. The **data graph** is the nodes and
relationships that Cypher and GQL queries match. Changing runtime wiring does not
require changing graph matching.

Read the first five sections in order: they cover the code layout, ownership,
the shared data boundary and one change followed end to end. Each later section
is a reference for one subsystem: descriptions, lifecycle, reaction failures,
bootstrap, reads, recovery, cleanup, graph definitions and configuration
changes, plugin hosting,
observability and diagnosis. [Reference: types, states and limits](#reference-types-states-and-limits)
collects the exact names, state machines and limits.
[Making and validating a change](#making-and-validating-a-change)
explains how to test and measure a change, and an appendix maps the
ComponentGraph-based design onto this one.

The specifications behind the configuration and compatibility code are
`docs/graph-definition/unified-design.md` and
`docs/graph-definition/compatibility-design.md` in the ComputationGraph
workspace, outside this repository; code comments cite their section numbers
(for example "spec 7.3").

Related documents:

- the [application developer guide](developer-guide/README.md), for building a
  solution rather than changing Drasi;
- the [data design](computation-graph-data-design.md), for record-by-record
  examples;
- the [runtime architecture review](runtime-architecture.md), for a generated
  type inventory and dependency matrix;
- the [capability comparison](componentgraph-vs-computationgraph.md), for the
  problems and scenarios this architecture addresses;
- the [remaining-work list](computation-graph-remaining-work.md), the single
  backlog of known issues, qualification work and improvements.

## Reading map

1. [How the code is organized](#how-the-code-is-organized)
2. [Ownership and the two assembly paths](#ownership-and-the-two-assembly-paths)
3. [Inputs, result nodes and query chains](#inputs-result-nodes-and-query-chains)
4. [Following one change through the runtime](#following-one-change-through-the-runtime)
5. [Data contracts, identity and ordering](#data-contracts-identity-and-ordering)
6. [Component descriptions and connection checks](#component-descriptions-and-connection-checks)
7. [Scheduling, readiness and lifecycle](#scheduling-readiness-and-lifecycle)
8. [Reaction delivery failures](#reaction-delivery-failures)
9. [Query execution, bootstrap and scheduled work](#query-execution-bootstrap-and-scheduled-work)
10. [Reading state without running another query](#reading-state-without-running-another-query)
11. [Stateful processing outside a query](#stateful-processing-outside-a-query)
12. [Recovery is a chain of completion boundaries](#recovery-is-a-chain-of-completion-boundaries)
13. [Resource ownership and cancellation-safe cleanup](#resource-ownership-and-cancellation-safe-cleanup)
14. [Live changes and persisted desired state](#live-changes-and-persisted-desired-state)
15. [Plugin hosting without a second executor](#plugin-hosting-without-a-second-executor)
16. [Observability](#observability)
17. [Inspection and diagnosing a running system](#inspection-and-diagnosing-a-running-system)
18. [Reference: types, states and limits](#reference-types-states-and-limits)
19. [Making and validating a change](#making-and-validating-a-change)
20. [Appendix: map from the ComponentGraph-based design](#appendix-map-from-the-componentgraph-based-design)

Code links point into this checkout. Named symbols identify entry points without
relying on line numbers, which move with edits.

## How the code is organized

### Crates

| Crate | Path | Responsibility |
|---|---|---|
| `drasi-lib` | [`lib/`](../README.md) | `DrasiLib`, the graph runtime, graph definitions, query authoring, built-in application components, managed configuration and observability |
| `drasi-contracts` | [`components/contracts/`](../../components/contracts/src/lib.rs) | Contracts shared by the runtime, the Host and plugins: envelopes, codecs, ports, component descriptions, delivery failures, lifecycle errors, the pause gate, owned-worker helpers and telemetry definitions. It owns no graph, storage or transaction. |
| `drasi-core-types` | [`core-types/`](../../core-types/src/lib.rs) | Shared values: `ComponentId`, `ComponentName`, `StreamId`, element models and `DataValue` |
| `drasi-core` | [`core/`](../../core/src/lib.rs) | The query evaluator, indexes and the [computation adapter](../../core/src/graph/query_adapter.rs) that binds an evaluator to transactional storage |
| `drasi-query-common` | [`components/query-common/`](../../components/query-common/src/lib.rs) | Query execution, publication, recovery and output state shared by the query plugin and DrasiLib's query APIs |
| `drasi-continuous-model-query` | [`components/continuous-models/query/`](../../components/continuous-models/query/src/lib.rs) | The query plugin: the Continuous Query kind `drasi.continuous-model/query` and the query factory `QueryConfig` queries use |
| `drasi-plugin-abi` | [`components/plugin-abi/`](../../components/plugin-abi/src/lib.rs) | The C ABI of plugin libraries: versions, tables and extension symbols |
| `drasi-plugin-sdk` | [`components/plugin-sdk/`](../../components/plugin-sdk/README.md) | The traits plugin authors implement, the export machinery and the conformance kit |
| `drasi-host-sdk` | [`components/host-sdk/`](../../components/host-sdk/README.md) | Loading plugin libraries, the proxies that drive them, Host services and managed recipes |
| Plugins | [`components/{sources,bootstrap,continuous-models,reactions}/`](../../components/PLUGINS.md) | Sources, bootstrap providers, continuous models and reactions |
| `drasi-instance-host` | [`components/instance-host/`](../../components/instance-host/README.md) | Running a `DrasiLib` instance in a separate process, including the child instances of isolation groups |
| `drasi-config-store-redb` | [`components/config_stores/redb/`](../../components/config_stores/redb/src/lib.rs) | The persistent configuration store; the in-memory store is part of `drasi-lib` |

Dependencies point one way. Plugins and the Host SDK may depend on `drasi-lib`
and the contracts; `drasi-lib` never depends on a plugin or on the Host SDK, so
tests that need those crates live in
[`lib-integration-tests`](../../lib-integration-tests).

### Modules inside `drasi-lib`

| Module | Owns |
|---|---|
| [`lib_core.rs`](../src/lib_core.rs), [`lib_core/ops/`](../src/lib_core/ops) | The public `DrasiLib` type: start, stop, shutdown and per-component operations, each available by ID and most by name |
| [`builder.rs`](../src/builder.rs) | `DrasiLibBuilder` and the `Query` configuration builder |
| [`definition/`](../src/definition.rs) | Graph definitions: loading YAML, compiling a definition into the desired configuration, export, fingerprints and the compatibility check ([`compatibility.rs`](../src/definition/compatibility.rs)) |
| [`management/`](../src/management.rs) | The configuration owner: desired state, acceptance receipts, the configuration change and its journal, update planning, directives, isolation, host-owned components and orphan pruning |
| [`graph/instance.rs`](../src/graph/instance.rs), [`instance/ops.rs`](../src/graph/instance/ops.rs) | The instance's root graph, its driver, startup and shutdown coordination, component lookup and renaming |
| [`graph/runtime/`](../src/graph/runtime.rs) | The `DrasiLib` APIs over graph components: translating query and component registrations into graph declarations, lifecycle events and removal |
| [`graph/engine.rs`](../src/graph/engine.rs) and [`graph/engine/`](../src/graph/engine) | `Graph`, `GraphBuilder`, `GraphControl`, the node processing loop ([`processing.rs`](../src/graph/engine/processing.rs)), the controller, reconciliation, the registry, factory contracts ([`specification.rs`](../src/graph/engine/specification.rs)), update planning ([`update_plan.rs`](../src/graph/engine/update_plan.rs)), resources, task ownership, reaction delivery and batching, retirement and recovery assessment |
| [`component.rs`](../src/graph/component.rs), [`hooks.rs`](../src/graph/component/hooks.rs), [`lifecycle.rs`](../src/graph/component/lifecycle.rs) | Component traits, lifecycle hook contexts and the observed state model |
| [`graph/query/`](../src/graph/query.rs) | `QueryConfig` authoring around the selected query factory: declarations ([`configuration.rs`](../src/graph/query/configuration.rs)), assembly ([`pipeline.rs`](../src/graph/query/pipeline.rs)), bootstrap state, scheduled work and the read API. Its `fixture` module is the evaluator DrasiLib's own unit tests use. |
| [`bootstrap.rs`](../src/graph/bootstrap.rs), [`ports.rs`](../src/graph/bootstrap/ports.rs), [`output.rs`](../src/graph/bootstrap/output.rs), [`composite.rs`](../src/graph/bootstrap/composite.rs) | Bootstrap sessions and bootstrap providers |
| [`bounded.rs`](../src/graph/pipe/bounded.rs), [`ranked.rs`](../src/graph/pipe/ranked.rs), [`retained.rs`](../src/graph/pipe/retained.rs), [`qos.rs`](../src/graph/pipe/qos.rs), [`shared_storage.rs`](../src/graph/pipe/shared_storage.rs) | Connections between components and their retention |
| [`incarnations.rs`](../src/graph/incarnations.rs) | The incarnation the graph assigns to each output numbering |
| [`producer_progress.rs`](../src/graph/recovery/producer_progress.rs), [`source_progress.rs`](../src/graph/recovery/source_progress.rs), [`delivery.rs`](../src/graph/delivery.rs) | Progress owners, their readers and completion ledgers |
| [`middleware.rs`](../src/graph/continuous_models/middleware.rs), [`transaction.rs`](../src/graph/continuous_models/transaction.rs), [`time_merge.rs`](../src/graph/continuous_models/time_merge.rs) | The built-in continuous models: stateful processing outside queries |
| [`inspection.rs`](../src/graph/inspection.rs), [`entities.rs`](../src/graph/inspection/entities.rs), [`inventory.rs`](../src/graph/inspection/inventory.rs) | `GraphInspector`, publication history, `TopologySource` and the inventory's entities and links |
| [`component_graph/`](../src/component_graph.rs) | The read-only `ComponentGraphView`, event history and status waits |
| [`application/`](../src/application.rs) | The built-in application source, reaction and bootstrap provider |
| [`observability/`](../src/observability.rs) | Logs, traces, metrics and lifecycle-event history |
| [`workers.rs`](../src/workers.rs) | Cancellation-safe ownership of spawned workers |
| [`error.rs`](../src/error.rs) | Public errors that keep their typed causes |

Shared types live in `drasi-contracts` or `drasi-core-types` and are
re-exported from `drasi_lib::graph`, so there is one type identity. Do
not copy an encoding, hash or contract back into `drasi-lib`, and do not move a
graph, storage or transaction owner into the contracts crate. The graph
definition document types (`drasi_contracts::definition`) and the
configuration change (`drasi_contracts::configuration_change`) are contracts
too; `drasi-lib` compiles and applies them.

## Ownership and the two assembly paths

### One instance owner, directly hosted queries

Each `DrasiLib` instance has one root ComputationGraph. Ordinary registrations
and component batches share that instance's namespace. Adding a batch
adds members to the same root; it does not create a competing runtime. Cloning
a `DrasiLib` value or a control handle does not create another graph.

The graph's vocabulary:

| Term | Meaning |
|---|---|
| Component | A lifecycle-owned unit with one role (`ComponentRole`): `Source`, `ContinuousModel`, `Reaction`, `Service` or `BootstrapProvider`, and an optional implementation kind (`<publisher>.<role>/<name>`). A Continuous Query is a continuous model with its descriptor's `continuous_query` flag set (`with_continuous_query`, `is_continuous_query()`). |
| Port | A named input or output with a declared schema. Data ports carry the live change stream; bootstrap ports carry addressed bootstrap sessions (`PortKind`). |
| Edge | A declared connection from an output port to an input port |
| Pipe | The object that carries envelopes along an edge, with its own capacity and delivery policy |
| Resource | A storage, bootstrap, identity or other service that a component needs. `ResourceSpecification` declares it; `ResourceHandle` supplies the typed service and its declared capabilities. |
| Factory | Code that constructs a component from a declared specification and its resolved resources (`ComponentFactory`) |
| Controller | The graph's lifecycle coordinator ([`engine/controller.rs`](../src/graph/engine/controller.rs)) |
| Node task | The graph-owned task that runs one component's processing |
| Revision, generation, epoch | The version of the declared topology; one constructed instance of a component; one lifecycle operation on that instance |

`Role` covers all eight roles; `ResourceRole` covers `StateStore`,
`SecretStore` and `IdentityProvider`. The thirteen-value `ResourcePurpose`
describes a resource's use, not its role: `StateStore` is the store itself,
`State` is state kept in it. Definitions declare `stateStores` and select
one with `stateStore` on components, admission, pipes and defaults.
Slots `indexes`, `storage` and `processing` keep their names.
Deliberate `Provider*` API names and query-engine index names remain.
See the [glossary](../../docs/glossary.md) and
[identifier grammar](../../docs/identifiers.md) for plugins, publishers and kinds.

A resource name, a matching database path or a capability label is not proof
that two users share one storage owner. Only the resolved `ResourceHandle` is.

Keep three relationship types apart:

| Relationship | Example | Runtime consequence |
|---|---|---|
| Data | A query output feeds a reaction input | Schema, routing, capacity and acknowledgement rules |
| Ownership or resource dependency | A journal uses a storage group; a producer reads its own port view of its subscribers' progress | Create prerequisites first; keep them until their users finish cleanup |
| Control or readiness | A connected component reports availability or sends a control request | Bounded control delivery that does not wait behind a full data pipe |

Data paths are acyclic. Resource dependencies have their own validation and
cleanup order and are not inferred from data edges. Control relationships do not
turn readiness notifications into data records.

Sources, continuous models and reactions are graph components at the root: built-in
application components, in-process components and plugin proxies. A graph
definition declares a query as a `drasi.continuous-model/query` continuous model, built
by that kind's factory from the registered component factories. The
`QueryConfig` APIs assemble the selected query factory's component and its
scheduled-work helper directly in the same graph; that
factory is selected explicitly, with `with_query_factory`,
`register_query_factory` or the pipeline's `query_factory`. A missing factory
is an error, not a reason to fall back to another implementation. The plugin
owns its evaluator, while graph resources own transactions and cleanup.
Queries have no separate execution host, private query graph or Host
evaluator call.

```mermaid
flowchart TB
    D[DrasiLib] -->|owns| R[Root ComputationGraph]
    R -->|owns| S[Source components]
    R -->|owns| Q[Selected query plugin component]
    R -->|owns| A[Reaction components]
    R -->|owns| N[Continuous models and services]
    Q -->|uses| EV[Shared drasi-core query evaluator]
    R --> TM[Scheduled-work source]
    S -->|graph changes| Q
    Q -->|graph changes| A
```

Solid arrows show ownership, not event delivery. A source can serve several
query inputs without any query owning the source's lifecycle.
Query-local subscriptions and storage still have their own cleanup obligations.

Read [`instance.rs`](../src/graph/instance.rs) for the root driver and
graph leases, [`runtime/configuration.rs`](../src/graph/runtime/configuration.rs)
for configuration-owner operations and
[`runtime/query_assembly.rs`](../src/graph/runtime/query_assembly.rs) for
query declarations. Generation-fenced lifecycle groups start and stop a
query together with its exclusive helpers, and the root task registry keeps all
processing and cleanup when a caller stops waiting. Stop decisions must inspect
every member of the group: a stopped evaluator can still have an active
helper. Ordinary stop APIs finish those helpers before
reporting completion, without stopping a shared source.

Failed definitions stay inspectable. The declaration resource holds
configuration metadata and any typed preparation error; it does not run the
query. Missing dependencies are waits, while invalid definitions are failures
that need correction. The
[lifecycle section](#declaration-construction-and-readiness-are-different-facts)
explains that distinction.

### Components have a permanent ID and an editable name

Every component has two identities:

- a `ComponentId`, an immutable UUID shared by the component instance and its
  graph node. Storage scopes, progress, lineage and routing use it;
- a `ComponentName`, a unique, case-sensitive name within the instance, which
  users choose and can change.

Both types live in
[`core-types/src/component_identity.rs`](../../core-types/src/component_identity.rs).
The type system keeps them apart: a UUID-shaped name is still a name.

| Rule | Code |
|---|---|
| `DrasiLib` assigns UUIDs and checks that a constructor used the assigned ID. Supplying a preconstructed object or an explicit UUID requires `with_allow_external_component_ids(true)`, which is fixed when the instance is built. | [`builder.rs`](../src/builder.rs), [`instance/creation.rs`](../src/graph/instance/creation.rs) (`ComponentIds`) |
| Framework helpers, such as a query's scheduled-work helper, get IDs derived from their owner's UUID and a fixed key (`ComponentId::derive_owned`), never from the owner's name. | [`pipeline.rs`](../src/graph/query/pipeline.rs) |
| In configuration, a string selects a component by name and `{"id": "<uuid>"}` selects it by ID (`ComponentReference`). Execution settings, fingerprints, plugin settings and stored records contain only resolved IDs. | [`component/reference.rs`](../../components/contracts/src/component/reference.rs) |
| A name reference waits as `DependencyWait::ComponentName` until a component with that name exists, then binds to that component's ID. A later rename, or reuse of the old name by another component, does not retarget it. | [`component_creation_identity.rs`](../tests/management/component_creation_identity.rs) |
| `rename_component_by_id` goes through the configuration owner, so the new name is stored with the desired configuration; the stored change touches only that component's record. In the graph it changes metadata and publishes a new revision. No plugin callback or lifecycle operation runs, and running components keep their wiring and progress. A graph definition renames a component by keeping its `id` and changing its name. | [`ops.rs`](../src/graph/instance/ops.rs), [`engine/identity.rs`](../src/graph/engine/identity.rs) |
| A new component without an authored `id` gets a random UUID, or, with `with_predictable_component_ids(true)`, a predictable one: a domain-separated SHA-256 over the instance ID, its name, its kind, its plugin's state fingerprint and version, its producers' IDs and its bound stores' names and kinds. Existing components keep their stored IDs. Predictable IDs, like a persistent configuration store, provide `stableComponentIds`, the capability a component whose persistent state is keyed by its ID requires. | [`builder.rs`](../src/builder.rs), [`compatibility/host.rs`](../src/definition/compatibility/host.rs) (`HostFacts`) |
| Public operations come in pairs, such as `start_continuous_model_by_id` and `start_continuous_model_by_name`. The `_by_name` form resolves the current name, then calls the `_by_id` form. | [`ops/`](../src/lib_core/ops) |

Components receive their inputs as bindings (the producing component's ID, port
and stream), not names; a reaction names its inputs by operator-chosen output
aliases, which do not change when a component is renamed. No name-to-ID
directory service is offered to plugins. Inspection reports what a reaction
reads as `ReactionRuntime.inputs`, the sources and continuous models it
subscribes to.

The [component-identity tests](../tests/graph/component_identity.rs) and
[public selector tests](../tests/management/public_component_selectors.rs) cover renames,
name reuse and concurrent additions.

### DrasiLib APIs are assembly, not a fallback engine

The DrasiLib APIs offer a query configuration interface over graph components.
ComputationGraph is the only engine, including in `--no-default-features`
builds; there is no runtime-selection feature.
[`graph/runtime.rs`](../src/graph/runtime.rs) translates registrations
into graph declarations and reads current objects from registry publications.
`DrasiLib`'s own methods are the one operation API; there are no per-kind
manager facades. Do not add component maps or processing loops beside the
graph.

[`pipeline.rs`](../src/graph/query/pipeline.rs) assembles configured queries
(`PipelineBuilder::build` and, inside an ID allocation scope,
`build_owned`). It selects the state store, creates the ranked input queue
and the query's resources, and connects the query component, its
scheduled-work helper and its bootstrap edges. A bug in how configured queries are wired usually
belongs here or in their runtime adapter, not in the core evaluator.

### Assembly shares execution and ownership

Components implement the graph contracts directly. Their data paths can
connect a source to a continuous model to a reaction without the `Query` builder.
Ordinary and explicitly assembled queries use the same query component.
Explicit assembly can omit ordinary configuration metadata and API adapters;
neither path creates a private query graph or another execution host. An
explicitly supplied source-host resource does not need a graph component with
the same name. A host borrowed from an instance source keeps that source's
dependency edges; source names in query metadata alone do not prove ownership.

Factories construct reconstructible components from declared specifications;
supplied objects are already constructed. Both enter the same ownership model.
An opaque supplied object does not become reconstructible because inspection can
display it.

Start with [`component.rs`](../src/graph/component.rs) for execution
boundaries and
[`engine/specification.rs`](../src/graph/engine/specification.rs) for
construction and resource contracts. The
[pipeline assembly tests](../tests/queries/pipeline_assembly.rs)
protect the shared behavior.

## Inputs, result nodes and query chains

### Learn the shared data boundary first

A query takes source changes on one side and publishes result-row differences
on the other. Inside the graph, standard sources,
continuous models and queries exchange the same **`drasi.graph-change` data** (schema
version 2). A query result is an ordinary graph node, so another query can
consume it without a query-to-source adapter.

```text
ChangeEnvelope                 one delivery's data and metadata
  ChangeSet                    an ordered collection of operations
    ChangeOperation            add, update or delete; identifies the record
      Record image             full element, property patch or partial before-image
```

The envelope also identifies its producer, stream and ordering policy. Handling
acknowledgements and storage transactions stay outside this immutable data. A
business element's identity is its element reference, a dataset namespace plus
an element ID. It is not the same thing as an envelope's delivery identity.

For a source node that starts as `{quantity: 8, note: "seasonal"}`:

| Change | Resulting properties |
|---|---|
| Patch sets `quantity: 3` | `{quantity: 3, note: "seasonal"}` |
| Patch sets `note: null` | `{quantity: 8, note: null}`; null is a value |
| Patch removes `note` | `{quantity: 8}`; an explicit removal |
| Full replacement `{quantity: 3}` | `{quantity: 3}`; omitted properties are gone |

Each row is an independent change to the initial node. A partial before-image
contains only known old fields; it is not a complete replacement or a removal
list. A patch can construct known state without a previous element, but that
does not make it a full image that the producer vouches for.

A query returning `RETURN p.name AS name, p.quantity AS quantity` publishes
nodes labeled `Result` by default, with those aliases as properties. The node's
namespace is the producing output's dataset namespace, and its element ID is an
opaque row identity supplied by the evaluator. Equal projected values can still
be different rows. **Key a result view by identity, not by its JSON values.** An
add installs a full node, an update replaces the full node and a delete removes
it. Query-facing grouping information travels in a checked annotation, not as
hidden business properties.

See [the detailed data contract](#one-graph-change-contract-for-source-continuous-model-and-query-data)
for typed values, exact operations, authority and wire rules.

### Query inputs name producer outputs, not only sources

A `QueryConfig` lists `inputs`. Each `QueryInputConfig` names a
`component` (a string selects a name, `{id: <uuid>}` selects an ID), an optional
output `port`, optional node and relation selections, a middleware
`pipeline` and an optional per-input `enableBootstrap`. A graph definition
names a query's inputs the same way. An input can be the output of a source, continuous model or query.

This builder creates a second query over an existing query's rows:

```rust
let count = drasi_lib::Query::cypher(drasi_lib::ComponentName::try_new("low-stock-count")?)
    .query("MATCH (r:Result) RETURN count(r) AS Items")
    .with_input_by_name(drasi_lib::ComponentName::try_new("low-stock")?)
    .with_result_label("LowStockCount")
    .build()?;
```

The corresponding configuration fields are:

```yaml
inputs: [low-stock]
result:
  label: LowStockCount
```

`with_input_port_by_name(component, port)` (or `with_input_port_by_id`), or
`inputs: [{component: low-stock, port: out}]`, selects a particular port.
Without a port, resolution uses the producer's declared primary output, or its
only output. Several outputs without a primary are an error. **Never guess `out`
when the producer is not yet present.** Keep the unresolved declaration and
resolve it against the producer's descriptor when the producer arrives.
`result.label` changes the result-node label, not the port schema. Both the
selected endpoint and the result label are part of the query's configuration
identity.

Read [`config/schema.rs`](../src/config/schema.rs),
[`config/input.rs`](../src/config/input.rs),
[`builder.rs`](../src/builder.rs),
[`runtime/query_assembly.rs`](../src/graph/runtime/query_assembly.rs) and
[`pipeline.rs`](../src/graph/query/pipeline.rs). Deferred binding is part of
graph reconciliation, not a retry worker of its own.

### A query chain needs a starting view as well as a live edge

Suppose `low-stock` already contains ten result nodes when `low-stock-count` is
added. A live pipe alone supplies later changes, not those ten nodes. Starting
both components successfully cannot repair that missing initial state.

| Situation | Required behavior |
|---|---|
| Both explicit queries are empty before the first event | Bind and ready the downstream path before admitting initial input |
| Add the downstream after the upstream has state | Bind live input first, capture a snapshot and its cursor, then suppress buffered changes covered by that cut |
| Restart a volatile downstream query | Rebuild its input view, including deletions that happened while it was stopped |
| Restart a persistent downstream query | Validate the saved producer epoch and replay after its committed input cursor; see [chained persistent queries](#chained-persistent-queries) |
| Intentionally read future changes only | Disable bootstrap explicitly; do not turn unavailable snapshot support into an empty snapshot |

When bootstrap is enabled and a query has neither a local provider
(`bootstrapProvider`) nor an application-supplied one (`query_bootstrap`),
ordinary assembly chooses one of two paths for each input:

| Input component | Bootstrap path |
|---|---|
| Declares a bootstrap output (`snapshot`): every query and source, and continuous models that register output snapshots | A bootstrap edge from that output to the downstream's `bootstrap` input. An upstream query serves its committed result snapshot through `BootstrapSnapshotServer`. |
| Any other graph output | `OutputBootstrapProvider`, which reads the output catalogue's snapshot and replay providers and binds the downstream query's progress owner |

A persistent query refuses input from a volatile producer unless the
connection keeps what the producer sent: a volatile producer, or a volatile
producer behind relays, is accepted when the input's connection provides
`persistence` (`StartContext::persistent_connections`).
`OutputBootstrapProvider` checks this during bootstrap, and input processing
checks it for every envelope (`GraphInputProgress::validate_durability`). A
hand-wired `ComponentBatch` gets only the edges it declares. Add a bootstrap edge
or attach a query-scoped provider when the downstream needs initial state.

Strict recovery reports gaps and changed epochs. Explicit `AutoReset` can reset
the **receiving query** and bootstrap it again for supported reset conditions.
It requires a bootstrap provider or a connected bootstrap input, and it refuses a
persistent reset while durable output destinations are bound. It neither resets
the upstream nor treats every error as permission to start empty.

See [`output.rs`](../src/graph/bootstrap/output.rs),
[`bootstrap.rs`](../src/graph/bootstrap.rs) and the query plugin's
recovery in [`query-common/src/recovery.rs`](../../components/query-common/src/recovery.rs).
The same evaluator processes the snapshot, the replay and later live changes.
Query readiness means initialization completed, not that every queued replay
item or output handoff has finished.

<a id="chained-persistent-queries"></a>

### Chained persistent queries resume through their data connection

A persistent downstream query that reads a persistent upstream query over a
bootstrap edge, the default path for configured query-to-query chains, commits
the upstream's output identity with its snapshot watermark and completion
marker. On restart its data connection asks the upstream to replay after that
identity and its last committed logical input sequence (`replay_after`), not
after the snapshot cut or the last enqueued item. The retained envelopes go
through normal processing before buffered live input, and receiving the
replay head does not advance the checkpoint.

A retention gap or a different producer epoch reaches startup as a
typed `Gap` or `EpochChanged`. Strict recovery fails without rescanning;
`AutoReset` resets and bootstraps the downstream again under the guarded reset
policy. The `indexed_edge_restart_*` cases in the
[loaded query-chain tests](../../components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain.rs)
cover a restart over the plain data connection, including an update and a
delete missed while the downstream was stopped. A process-kill test of a
durable chain is not yet written:
[CW-109](computation-graph-remaining-work.md#cw-109).

## Following one change through the runtime

One path carries a change from a source to its subscribers:

```text
source output -> continuous model or query input -> reaction or another continuous model
```

Consider a source update that makes a product enter the low-stock result:

1. The source component writes a graph-change envelope to its output port,
   stamped with its stream, its sequence and any resumable source position
   (`DeliveryPosition`).
2. The query's input connection carries it. Query assembly connects each input
   through a ranked pipe into the query's shared bounded inbox
   (`RankedInputQueue`), which applies backpressure; an input from a producer
   that admits durably uses its QoS connection instead. A source change and an
   upstream continuous model's output take the same path.
3. The graph selects an available input and calls the Continuous Query. The
   continuous model interprets source and progress metadata and calls the shared
   evaluator through its storage owner. Input-local middleware uses the
   host-resolved component, port and stream binding as its scope; snapshot
   providers supply trusted origins too. Preserve element namespaces, and never select a
   pipeline from an incoming producer annotation.
4. With atomic publication, index mutations, input progress, the canonical
   result nodes and output history commit together. The query then publishes
   its in-memory result view, confirms `QuerySourceProgress` (the query's
   committed input) and returns output to the graph. This progress publication
   can happen before outgoing delivery. Ordinary downstream sends are not part
   of the transaction; a proven shared-storage group can include its journal
   appends.
5. The graph forwards the emitted envelopes through the selected output pipes.
   When every required branch has accepted a batch, it calls the continuous model's
   `delivery_completed` hook and drains bounded continuations, which are further
   emissions for the same input. Only after that work succeeds does it publish
   optional graph-owned handled-input progress and complete the upstream
   `Handled` acknowledgement.
6. Reactions connected to the query receive its committed results; a reaction
   with a snapshot input first receives the query's current contents. The
   reaction adapter applies its declared handling contract. Acceptance into a reaction's own queue is not proof that
   an external effect completed.

The query's output is the same graph-change data as its input, so step 5 can
feed another query's or continuous model's input without an adapter. Every
envelope also carries a transient execution context (trace context) beside the
data; a continuous model copies its input's context to its outputs (see
[Observability](#observability)). Graph-owned processing tasks enforce routing,
validation and confirmation; the controller coordinates their lifecycle and
owned cleanup rather than polling their business futures inline.

`run_node` in [`engine/processing.rs`](../src/graph/engine/processing.rs) is the best single
place to understand this loop. It keeps at most one pending receive per input
edge, validates output batches before forwarding, and completes an input's
acknowledgement only after the relevant processing, forwarding and continuation
work succeeds. A buffering continuous model can return no output; if that return
acknowledges recoverable input, the continuous model must already have persisted it.
Reactions take a separate path through
[`engine/reaction_batching.rs`](../src/graph/engine/reaction_batching.rs), which
retains each unacknowledged input until it is delivered (see
[Reaction delivery failures](#reaction-delivery-failures)).

The codec boundaries are in
[`graph_codec.rs`](../../components/contracts/src/wire/graph_codec.rs) and
[`query_codec.rs`](../../components/contracts/src/wire/query_codec.rs). Follow them
when data arrives correctly at one interface but disappears or changes meaning
at another.

**Case: the input advanced but the result did not.** A product's quantity
changes from 8 to 7, and the query selects quantities below 5. The query commits
the new input position without emitting a result batch, and its output sequence
does not advance. This is normal processing, not a stalled worker. Conversely,
observing that input checkpoint does not prove that an earlier output has
finished downstream handling. Use the
[completion boundaries](#recovery-is-a-chain-of-completion-boundaries), not a
one-input/one-output counter.

**Fan-out is not a transaction.** Independent branches are sent one after
another. A slow branch backpressures the producer, and earlier branches may have
accepted an emission when a later send fails. Forwarding errors keep that
partial-acceptance information. The exception is one append shared by several
subscribers of the same QoS channel, not graph-wide atomic delivery.

## Data contracts, identity and ordering

### Envelopes carry data; resource capabilities stay outside them

An envelope contains an immutable change set, producer metadata,
annotations and lineage. A change set preserves operation order and
distinguishes full, partial and patch record images. Its schema includes exact
identity, version, encoding and definition bytes, and executable validators
check records. A matching schema name or fingerprint is not sufficient proof of
compatibility. Schema compatibility also does not turn arbitrary records into
Cypher data: the standard graph-change codec supplies the mapping for graph
data. Ports whose complete schema descriptors match connect directly, including
a custom schema that a factory declares and implements on both ends. Only formats
that differ need an intentional conversion continuous model. The next subsection
describes the one standard contract.

Immutable payloads are shared on in-process fan-out. Appending an annotation
creates branch-local history without mutating another branch. A continuous model
derives a new envelope with its own stream and sequence and keeps the input's
context and lineage. Lineage records ancestry; it is not a multi-input commit
protocol or a checkpoint authority. Lineage depth is bounded (`MAX_LINEAGE_DEPTH`,
1,024), and emission validation and both codecs enforce the bound.

This is not end-to-end zero-copy: compatibility conversion, decoding,
persistence and FFI still allocate or serialize. Keep transactions,
acknowledgements and storage handles out of annotations; those are local
capabilities with ownership rules, not immutable data.

The shared implementations live in `drasi-contracts`, and runtime
imports re-export the same types. Read
[`data.rs`](../../components/contracts/src/data.rs) for validation,
[`envelope.rs`](../../components/contracts/src/wire/envelope.rs) for
sharing and derivation and
[`ports.rs`](../../components/contracts/src/graph/ports.rs) for
connection compatibility.
[`codec.rs`](../../components/contracts/src/wire/codec.rs) is the
persisted JSON envelope format;
[`binary_codec.rs`](../../components/contracts/src/wire/binary_codec.rs)
is the full-fidelity binary format. Changing one does not migrate the other.
Tests in [`graph/codec.rs`](../tests/graph/codec.rs) and
[`graph/graph_codec.rs`](../tests/graph/graph_codec.rs) check round
trips and meaning, not only successful deserialization.

### One graph-change contract for source, continuous model and query data

Standard sources, middleware and queries publish `drasi.graph-change` schema
version 2, encoded as `drasi-element-msgpack-v2`. Custom formats are supported
on ports whose factories implement them. For standard graph data, a
query's output can feed a compatible reaction, middleware or another query directly,
without a separate query-row decoder. When maintaining this path, keep these
rules:

- **Records are canonical element data.** A record is an `ElementImage` (full),
  an `ElementPatch` (set values plus a separate removal set) or an
  `ElementBeforeImage` (partial), encoded as bounded MessagePack with shared
  `DataValue` properties. The operation kind lives in `ChangeOperation`, outside
  the payload. Null, set and removed are three different outcomes. The model
  mirrors this: `SourceChange::Update { element, removed_properties }` sets every
  supplied property (null is a value) and removes only the listed names, and
  `SourceChange::Replace { element }` is an explicit full replacement that
  `decode_changes` returns as `Replace` rather than folding it into `Insert`.
  Keep the set and removal names disjoint (`SourceChange::validate`). Rich
  values, including temporal and spatial values, collections, expressions,
  ranges and `Awaiting`, cross through validated shared values. Values outside
  the compact `ElementValue` variants use its `Typed` route. Expressions remain
  inert data at the codec and transport boundary. Canonical positive integers use
  the unsigned representation and negative integers the signed one; preserve
  numeric meaning rather than assuming internal enum tags stay unchanged. Do not
  replace the canonical path with a lossy JSON round trip.
- **A query result is a node.** `ResultNodeProjector` builds it: label `Result`
  by default (or the configured `result.label`), properties named by the
  `RETURN` aliases, the opaque row identity as the hex element ID, and the
  output's dataset namespace as the element namespace. Nothing query-specific is
  stored in the node. Row kind, grouping flags and ordinals live in the scoped
  `drasi.query-projection.v1` annotation, which is trusted only when it was
  written for the envelope's own change set; `QueryChangeCodec::is_query_output`
  is the check. There is no adapter component between queries and no decoder for
  any other query-row format. Subscribers that materialize results, including the
  dashboard, keep aggregate groups in the same identity-keyed row collection as
  other results. A separate latest-aggregate slot leaves snapshot rows stale and
  loses independent groups and deletions.
- **Result updates are full replacements.** Added rows carry full nodes; updates
  use `Updated` with `Replace` semantics and a full after-image. Ordinary row
  updates also carry the full before-image; aggregation has one only when the
  evaluator supplied it. Removals use `Deleted` with the old full node. A `Noop`
  produces no operation. Aggregation and default flags are query-facing context,
  not commands to delete a row. These rules justify a simple keyed replacement
  view for query results, but not for arbitrary source patches.
- **Row identity is opaque and the dataset is scoped.** The identity comes from
  the evaluator signature, so equal values can be separate rows. The dataset
  namespace (`output_identity::dataset_namespace`) hashes the construction
  scope, graph, component and output port into a bounded `drasi.output/<hash>`
  string; epochs and sequences are deliberately outside it. Anything that
  authorizes or routes by element namespace, such as the bridge allow-list, must
  list the exact derived namespace. Query metadata alone never grants wider
  authority.
- **Ordering is explicit.** `SystemMetadata.ordering` is `EventTime` (the
  default for sources; business time rejects stale changes) or
  `ProducerSequence` (derived query output). `ProducerSequence` is valid only
  after the receiver has validated the producer's identity, output epoch and
  accepted sequence, so a query rejects it without a current
  `GraphProducerProgress`. Business times travel unchanged. Queries stamp their
  output with that progress. A persistent output epoch is stable across
  equivalent reconstruction and changes on reset; a newly constructed volatile
  object gets a new incarnation from the graph (see
  [Incarnations](#incarnations-order-an-outputs-numberings)). A stop and start
  of the same retained object keeps its incarnations. `QueryInputBatch` carries the ordering into
  the same `QueryEvaluator` for both policies; do not add a second evaluator for
  derived data.
- **Control is event-local.** `SystemMetadata.control` carries a checked kind
  and an opaque payload. Scheduled `Future`/`FuturesDue` work is a
  `drasi.graph-control.v1` control, not a fake patch. `derive` does not copy
  control or ordering, and annotations or lineage never become a control, so
  fresh derived data is not mistaken for scheduling. `reemit` and an unchanged
  relay keep both. A historical control is provenance only.
- **Clocks keep their meaning.** Result-node images use business event time,
  falling back to the supplied production time when it is absent. The ordinary
  result's timestamp is production time, including for scheduled output.
  Envelope logical event and due times stay separate from transport counters and
  local wait clocks. Result metadata is projected at the application reaction
  boundary, not duplicated throughout execution.
- **One format version each.** The binary envelope codec
  (`BinaryEnvelopeCodec::VERSION`) and the plugin ABI (`ABI_VERSION`,
  `WIRE_VERSION`; see [Plugin ABI versions](#plugin-abi-versions-and-load-time-checks))
  have no reader or migration for earlier formats or for other query-row
  records. Hosts and libraries built from different revisions are a build
  problem to fix, not data to convert.

Code: [`graph_codec.rs`](../../components/contracts/src/wire/graph_codec.rs),
[`result_node.rs`](../../components/contracts/src/wire/graph_codec/result_node.rs),
[`query_codec.rs`](../../components/contracts/src/wire/query_codec.rs),
[`element_image.rs`](../../components/contracts/src/data/element_image.rs),
[`element_patch.rs`](../../components/contracts/src/data/element_patch.rs),
[`data_value.rs`](../../core-types/src/data_value.rs) and
[`identity.rs`](../../components/contracts/src/output/identity.rs).
The [data design](computation-graph-data-design.md#8-graph-data-and-a-query-example)
explains the records and their consequences.

The receiving component's protocol matters as well as its schema:

| Boundary | What it accepts |
|---|---|
| HTTP, gRPC and SSE notification reactions | Source, continuous model or query graph-change data; output identity comes from declared input bindings |
| Application reaction | The query projection converted to a `QueryResult` |
| Query input | Graph changes plus its explicitly supported control, bootstrap and complete-transaction protocols |
| Snapshot-replacing reaction input | Recovery snapshots, only when that input registers a replacement handler |

The network path does not require a query annotation. It also does not
treat scheduling controls or snapshot and progress recovery frames as ordinary
notifications. Check
[`network-common/src/wire.rs`](../../components/network-common/src/wire.rs)
and [`graph_view.rs`](../../components/contracts/src/data/graph_view.rs)
separately from the `QueryChangeCodec::to_query_result` boundary used by the
application reaction.

**There is no mandatory state store or materializer.** Each component owns
whatever storage it needs: a query keeps indexes and result nodes, and a
stateless continuous model or reaction may keep none. Durability is declared per
component (see [Component descriptions](#component-descriptions-and-connection-checks)),
not imposed by the framework. Do not add a framework-wide materialized view as a
prerequisite for a node.

Output readers are available in-process and through the read and follow
extensions; see [reading state](#reading-state-without-running-another-query)
for their ownership and bounds.

`PortFormatCatalogue`, `ComponentFactory::port_formats` and plugin
`Capabilities::port_formats` resolve only formats a factory implements. A
factory opts into the `ports` configuration field; factories that do not declare
it reject that field. Standard factories expose graph-change data only. Matching
custom-schema ports connect directly; differing formats need an intentional
conversion. See
[Choosing a port format](../../docs/reference/schemas-ports-pipes.md#choosing-a-port-format).

The [stateful Continuous View](../../components/continuous-models/view/README.md)
provides a separate maintained projection on the shared stateful continuous model
runtime. It is not a mode of `map` or `jq`. `ORDER BY`, `LIMIT` and `SKIP` are not
supported query syntax.

### Event time and progress sequence answer different questions

**Business time describes when a fact applies; validated progress describes
which producer revision was processed.** For `EventTime` inputs, source-change
time also rejects stale mutations. For `ProducerSequence` inputs, the validated
producer revision admits corrections even when their business time is older.
Neither policy permits substituting receipt time or an arbitrary record property
for the required authority.

For example, a late source contribution may correct a query's total at business
time 90 after that query already published a total at time 100. The downstream
query must apply the later **output revision**, not reject it as stale source
data or rewrite time 90 to 100.

| Identity or position | Scope and purpose |
|---|---|
| Element reference | A business node or relationship: dataset namespace plus element ID |
| Query row identity | Opaque evaluator row or group identity; not a hash of the displayed columns |
| Query recovery identity | Instance and construction scope, graph, query, configuration and optional volatile incarnation |
| Producer epoch and logical sequence | The immediate output history and the revision a downstream owner accepted |
| Transport emission sequence | Transmissions on one stream, including replay of older logical output |
| Component generation and operation epoch | Runtime replacement and lifecycle races; not durable data-history identities |
| Source position | A source-specific replay position, such as a WAL, binlog or commit-and-row position |

For query outputs, the producer epoch is derived from the complete
`QueryRecoveryIdentity` plus the output reset generation:

| Event | Identity consequence |
|---|---|
| Re-emit saved output | Same logical change and output identity; a new transport delivery may be assigned |
| Reopen a persistent query with the same scope, configuration, stores and reset generation | Compatible recovery identity and producer epoch |
| Reset output history | New reset generation and producer epoch; the dataset namespace need not change |
| Stop and start the same volatile object | The incarnation can remain; a bootstrap reset can still change the reset generation |
| Construct a new volatile query object | New incarnation; it cannot silently resume persistent downstream input |
| Replace the runtime component | New component generation; the durable epoch follows recovered state, not this counter |

Ordinary and directly constructed queries use their graph and query IDs under
the enclosing instance scope. Catalogue transport counters survive replacement.
Storage written under any other namespace is neither read nor adopted, and that
incompatibility does not authorize deleting it.

Every output stream has one producer and increasing transport emission
sequences. A replay can emit the same logical output again with a new transport
sequence. Persistent queries also carry query identity, generation and logical
result positions. Stateful graph producers carry their own logical progress.

This distinction matters after transformation. Suppose source events 1 and 2
become merger outputs 2 and 1 because event 2 has an earlier source time. A
downstream query must checkpoint the **merger's** output sequence, not the
inherited raw source sequence 2, which would then wrongly suppress event 1.

`GraphInputProgress::from_envelope` in
[`producer_progress.rs`](../src/graph/recovery/producer_progress.rs)
distinguishes immediate producer progress from inherited provenance.
The shared [query identity contract](../../components/contracts/src/query/identity.rs)
defines `QueryRecoveryIdentity`, and
[`output/identity.rs`](../../components/contracts/src/output/identity.rs)
defines the dataset namespace and canonicalizes retry comparisons for replay
and delivery. Reuse these rules rather than
building an identity from a timestamp, record key or transport envelope ID.
Query outputs exclude their own post-commit profiling timings from that
comparison, even when they use the common graph-producer identity; inherited
timings remain part of the content. Otherwise a shared journal's atomic append
and the query's later live forwarding would disagree about the same logical
output. The [producer-provenance tests](../tests/queries/producer_provenance.rs)
cover the distinction through derived streams.

For a validated stateless path to a subscriber's progress owner,
`GraphInputProgress::with_subscriber_boundary` can restore the original producer
boundary. `GraphProducerProgress::read_boundary` reads that metadata from the
envelope lineage; matching a source name or copying an annotation is not proof.
Retained paths preserve already queued input through supported replacement.

Carry the producer role for normal and batched inputs, including the validated
original boundary. An ordinary continuous model that expands one query result into two
envelopes must not label both outputs as the ancestor query's same logical result
and discard the second as a duplicate. Conversely, a validated stateless relay
must preserve the original query's logical result position rather than
substitute its transport counter. Original and immediate transport progress
advance independently. The
[handled-input regressions](../tests/recovery/input_progress.rs) cover both
cases and completion after continuations.

### Incarnations order an output's numberings

The graph, never the component, assigns every output an **incarnation**: a
`u64` in microseconds since the Unix epoch, taken when a component object
first starts. It is `max(now, floor + 1)`, where the floor is the highest
incarnation recorded for that output, by a persistent channel it writes to or
earlier in this process, so two starts in one clock tick, or a clock behind
the floor, still get a higher one. Each assignment reserves a block
(`INCARNATION_BLOCK`, 1,024) above it, from which the object may begin later
numberings of its own (a reseeded volatile view, a reset) without choosing an
incarnation itself. The same object gets the same incarnations at every
start; a new object gets higher ones. Components read theirs from
`StartContext::output_incarnation`.

Persistent channels and subscribers' input progress order a producer's
positions by `(incarnation, sequence)` (`GraphProducerProgress::position`,
`live_position_is_new`). A higher incarnation is a new numbering. A lower one
from a live producer is refused as a clock regression
(`PositionError::ClockRegression`); on a `journaled` input it is a resend
from the journal. A durable output keeps its incarnation with its data and
changes it only when it is recreated or reset, which rebuilds its subscribers'
input progress, so a subscriber refuses a durable producer whose incarnation
changed under it. The incarnation also appears in the
network reactions' delivery IDs,
`{component}/{port}/{incarnation}/{sequence}.{ordinal}`
([`network-common/src/config.rs`](../../components/network-common/src/config.rs)),
so a destination can deduplicate across producer restarts.

Read [`incarnations.rs`](../src/graph/incarnations.rs),
[`producer_identity.rs`](../../components/contracts/src/graph/producer_identity.rs)
and `validate_recorded` in
[`producer_progress.rs`](../src/graph/recovery/producer_progress.rs).

### Ordinary ordering preserves each producer's progress

The configured query inbox is a `RankedInputQueue` shared across the query's
inputs. It compares the earliest admitted sequence from each producer by source
time, configured input rank and sequence. It never moves a later sequence ahead
of an earlier outstanding event from the same producer, even if timestamps go
backwards; otherwise a simple high-water checkpoint could skip unprocessed
input.

Admission to this inbox blocks when it is full; the query's dispatch mode
governs its output subscribers. Changing the order of the input list changes the
query's configuration identity. Inspect
[`ranked.rs`](../src/graph/pipe/ranked.rs) and the shared
[`ordered_heap.rs`](../src/graph/pipe/ordered_heap.rs) before changing
these rules.

Direct graph fan-in defaults to arrival order (`InputMergePolicy::Arrival`).
Its `EventTimeAcrossStreams` policy compares the stream heads that are currently
available. Neither waits for unseen events or establishes a cross-source
watermark.

### Explicit source-time merging owns the reorder problem

`SourceTimeMergeModel` is the opt-in component for buffering and
reordering within sources. Every input must carry a source-change timestamp,
supplied by the source. The envelope type can represent an absent timestamp, but
that does not authorize a fallback in this continuous model.

The merger keeps a time-ordered buffer and a separate residence-deadline index.
An event becomes eligible when every active source has progressed far enough
beyond it, or when its residence deadline expires. Optional idleness removes a
quiet source from the early-release calculation. The component emits the
earliest eligible buffered event, one per continuation, under downstream
backpressure.

An expired residence deadline makes the ordered prefix through that event
eligible; maximum wait is not a downstream delivery deadline. Idleness is not
proof of completeness: when all sources are idle, residence deadlines still
govern release. Local monotonic time controls waiting, never event order.

For example, once outputs have advanced to source time 100, an event arriving at
time 90 cannot enter the main output without breaking order. The default policy
keeps it and fails. Explicit alternatives route it to a separate late port or
discard it with a warning and a counter. Equal times are allowed; configured
source rank breaks ties among events buffered together.

Count and binary-byte limits include buffered, held and unconfirmed events. A
full buffer rejects new input rather than silently evicting an event. Durable
mode saves the buffer, progress, frontier and pending output in one atomic
bounded snapshot. Reopening conservatively restarts residence waits. Snapshot
writes grow with buffer size; this is not a paged large-window reorder engine.

The design is in [`time_merge.rs`](../src/graph/continuous_models/time_merge.rs) and
[`time_merge/recovery.rs`](../src/graph/continuous_models/time_merge/recovery.rs);
[time-merge tests](../tests/transactions/time_merge.rs) cover time behavior and
graph integration. The [feature guide](../../docs/reference/time-merge.md) defines
the exact policies and administrative resolution of held events.
`SourceTimeMergeDefinition::specification` supplies the standard
`drasi.continuous-model/source-time-merge` factory recipe, and Host and Server share the pinned
`sourceTimeMergeStorage` resource recipe. Custom schemas use direct Rust
construction. There is no explicit source-watermark protocol or retroactive
query correction, and the factory's canonical scope does not migrate state from
other direct-constructor namespaces.

## Component descriptions and connection checks

A component **declares** what it guarantees as **claims**: capabilities it
provides and requires at its sites. One matcher compares those claims with
what the producers, connections, resources and environment provide, so an
incompatible configuration is refused where it is written instead of losing
data later. Compatibility is always declared: the graph never infers it from
resources, configuration keys or a first delivery. A capability that is not
claimed is not provided, and a requirement that is not claimed requires
nothing.

The vocabulary lives in
[`capability.rs`](../../components/contracts/src/component/capability.rs), the
matching rules in
[`compatibility.rs`](../../components/contracts/src/component/compatibility.rs)
and the declaration and relational facts in
[`description.rs`](../../components/contracts/src/component/description.rs);
all are re-exported from `drasi_lib::graph`. DrasiLib's configuration-time
matcher is [`definition/compatibility.rs`](../src/definition/compatibility.rs).
The engine's checks are tested in
[`component_description.rs`](../tests/graph/component_description.rs).
For the author's view, see
[Declare what a component guarantees](developer-guide/README.md#declare-what-a-component-guarantees)
in the developer guide.

### What a declaration contains

An `InstanceDeclaration` has four parts:

| Part | Type | Meaning |
|---|---|---|
| `provides`, `requires` | `Vec<Claim>` | Capabilities the instance provides and requires, each at a `Site`: the component, one port, every port of a direction, or a slot (a dependency the component binds a resource to) |
| `relations` | `ComponentDescription` | Relational facts that are not capabilities: a reaction's permanent-failure policy, per-port relay/atomic relations and bootstrap facts, a source's bootstrap coordination and element identity |
| `fingerprints` | `Option<Fingerprints>` | The configuration's state and runtime fingerprints with the kind's fingerprint version; `None` uses the fallback (see [Live updates](#live-updates-assess-then-apply-at-a-boundary)) |

The capability set is closed and versioned with the plugin ABI
(`Capability::ALL`). Each capability is asked in one dimension
(`Capability::dimension`):

| Dimension | Capabilities | Asked of |
|---|---|---|
| Connection | `restartableOutput`, `outputIdentity(volatile)`, `outputIdentity(durable)`, `replay`, `startingState`, `atomicCommit`, `exactlyOnceDelivery`, and the transport terms `fifoPerStream`, `rankedEventOrder`, `backpressure`, `explicitAcknowledgement`, `transactions`, `retainedHistory` | The connected producer's output and the connection (pipe) between them |
| Binding | `persistence` | The resources bound to a slot; at the component, that its own state survives a restart |
| Scope | `stableComponentIds`, `configurationPersistence`, `reconstructible`, `secrets`, `identity`, `temporaryStorage`, `childInstanceIsolation` | The environment of the component's scope: the configuration store, the host and the providers in it |

The laws of the set (`provided_closure`, `InstanceClaims::with_laws`) add
what a claim implies: `outputIdentity(durable)` also provides
`outputIdentity(volatile)` and `restartableOutput`, and
`configurationPersistence` also provides `stableComponentIds`. What a
connection provides follows the connection law (`connection_provides`): a pipe
that accepts durably, replays and applies backpressure provides `persistence`
and `replay`, and the connection provides `exactlyOnceDelivery` when the
output provides `outputIdentity(durable)` and either the output or the pipe
provides `replay`.

An output that claims no identity carries none of its own, such as a source
whose outputs carry only source replay progress, or a relay
(`OutputRelation::RELAY`), which carries its input's progress boundary forward.

`InstanceDeclaration::validate` checks a declaration against its descriptor:
every claimed port must exist with the right direction, a relay output claims no
identity, `replay` requires `outputIdentity(durable)`, a durable output identity
requires the component to provide `persistence`, and a paired bootstrap output
must serve its source's namespace and complete durably.

### Kind lists

A factory publishes four lists for its kind (`KindCapabilities`): `provides`
and `requires` (every instance) and `may_provide` and `may_require`
(depending on the configuration). Every instance's claims lie within them
(`KindCapabilities::admits`); a claim outside them is a defect of the factory,
a terminal creation failure, never a refusal of the configuration. At
configuration time a declaration outside the lists is reported at the
component's `kind`. Tools read the lists without asking a factory
(`FactoryRegistry::kind_capabilities`; a plugin's metadata carries them).

### Where declarations come from

| Component | Source of the declaration | Checks |
|---|---|---|
| Factory-built | `ComponentFactory::declare(&DeclareContext)`, which must be pure: no construction, resources or I/O. It sees configuration with secrets as placeholders and bound resources only through their claims (`DeclareContext::bound`). It also applies the factory's own rules that its schema cannot express: an error carrying a `ConfigurationRefusal` refuses the configuration at the setting it names. | Configuration management asks it before it commits a change that adds or updates the component, and the graph asks again at each build. A `declare` error at a build is a terminal creation failure. An invalid declaration is `GraphError::Incompatible` in the creation phase, and a claim outside the kind's lists a terminal creation failure. Each slot requirement is compared with its bound resources' claims (`check_dependency`). After construction, and after an in-place update, the instance's `claims()` and `description()` must equal the declaration; otherwise creation fails with `Incompatibility::InstanceDescription` (`declared_description` in [`compatibility.rs`](../src/graph/engine/controller/compatibility.rs) and the construction path). |
| Application component | DrasiLib declares it itself from the constructor the program supplies | The same checks as a factory-built component |
| Supplied (preconstructed) | `Component::claims()` and `Component::description()`, captured once when the component is registered | No factory comparison and no slot checks |
| Plugin | The plugin's `Factory::declare(&DeclareRequest)`, which runs the factory's configuration parsing and validation minus construction | The SDK checks each declaration against the kind's lists; the Host adds the facts of the bootstrap ports it owns, validates the declaration, and refuses a Host-owned subscriber whose identity-keyed inputs are undeclared. It never interprets plugin configuration. |

Resources declare their claims with `ResourceHandle::with_claims` or
`with_persistence`. A store provides `indexedState` and `keyValueState`
(`state_store_claims`), and `persistence` exactly when committed data survives
a process restart. A temporary store keeps both services, losing only
`persistence`. Handles built by hand for storage-service slots must carry
`.with_claims(drasi_lib::graph::state_store_claims(store.as_ref()))`;
`QueryStateStoreResource::handle` already does. DrasiLib's `QueryConfig` assembly declares its queries like
the query plugin does (`indexed_declaration` in [`query.rs`](../src/graph/query.rs)):
every output provides `startingState`; on a store with `persistence`, the
query provides `persistence`, its outputs a durable identity with `replay`
(and `atomicCommit` under atomic publication), and it requires
`restartableOutput` of each producer it reads and `stableComponentIds`; on
another store its outputs have a volatile identity. The middleware continuous
model requires `persistence` and `indexedState` of its `indexes` slot and provides durable
outputs in durable mode, and volatile outputs otherwise.

M1.h checks each slot capability independently. The Host adds requirements
for what it reads and writes: `indexedState` of `processing`, `keyValueState`
of `state`, `source_progress`, `input_progress` and `delivery`. Delivery's
requirement is unconditional; the other service claims enter the kind's
`mayRequire` and are declared when bound. A declared `QueryConfig` query
requires `indexedState` of `indexes`; the configuration check uses its
supplied batch handles' claims. Persistent middleware/transaction/merge
models require `indexedState`; durable QoS, retained and admission journals
and shared-storage/shared-QoS construction check their actual store too.
An application component's `storage` slot imposes no automatic service
requirement, because the program owns its use. See the
[slot table](../../docs/reference/capabilities.md#state-store-services-and-slot-requirements).
All current stores provide both services; key-value-only stores remain CW-178.

### When the graph compares them

The same pure functions of `drasi-contracts` decide at three check points:

| Check point | Where | What it matches |
|---|---|---|
| 1. Configuration | `definition::check_configuration`, run by the configuration owner for every request that changes the desired state (`Driver::check_configuration`): a definition apply, merge or preview, a partial edit, seeding, `apply_desired_state`, a snapshot restore | The **whole** proposed state: each input against its producer and connection, each slot against its bound resources, each scope requirement against the environment derived from the configuration store's and providers' claims and the host's `HostFacts`, the activation wait graph (no cycle), bootstrap pairing, one owner per `qos` channel, and the plugin's own refusal for what the change adds or updates. A component with a reference that is unset now is matched when it is built. |
| 2. Start and build | `management::creation::check_start` at each start, after references resolve with this run's values; `ManagedCreationCheck`, installed on the graph, at each build, after the factory declares the instance with that build's values | At start, a problem of no component in particular refuses the start: an application component or store the program does not supply, a constructor for one the configuration does not declare, or a temporary store without a temporary directory. A component that does not match, for example one whose scope requirements this process cannot meet, is not created, and the rest start. |
| 3. Binding | The controller's `check_edge_compatibility` (`check_edge`), `check_dependency` and the bootstrap-edge checks | Each edge and resource as it is bound, with the actual pipe |

A refusal at check point 1 is a `DefinitionError` whose issues each name
their location in the definition, as a path of keys and list indices (for
example `continuousModels.late-orders.config.query` or
`reactions.notify.inputs[1].as`), and say what to change. A whole-state check
means a one-entry merge that removes a provider is refused at every
requirement that used it.

For an input, `match_input` decides:

| Subscriber input requires | Accepted when |
|---|---|
| Nothing | Always |
| `restartableOutput` | The output provides it, or the connection provides `persistence`: a volatile producer behind a persistent, lossless channel is accepted |
| `outputIdentity(volatile)` | The output provides a volatile or durable identity |
| `outputIdentity(durable)`, `startingState`, `atomicCommit`, `replay` | The output provides it |
| `exactlyOnceDelivery` | The output provides `outputIdentity(durable)` and the connection provides `exactlyOnceDelivery` |
| A transport term | The connection provides it |

A `qos` connection whose channel keeps replay receipts (`recovery: replay`)
also requires `persistence` of the store it is kept in and
`outputIdentity(durable)` of the producer's output, because it recognizes
outputs it receives again by their producer's durable identity.

An edge whose endpoints are not constructed yet is not checked; it stays
`BindingState::Declared` until both ends exist. A mismatch never rejects the
graph change:

- the edge becomes `BindingState::Failed` and stays unbound, with its data
  availability `Unavailable`;
- the subscriber gets a terminal `FailurePhase::Binding` failure carrying
  `GraphError::Incompatible`, and its realization becomes `Blocked`;
- unrelated components bind and start normally;
- reconciliation clears the failure when either side changes or the edge is
  removed (`is_edge_incompatibility`).

The error names both ends and the missing capability, for example "input
'…:in' cannot be connected to output '…:out': the input requires
`outputIdentity(durable)` of the producer's output, which provides
`outputIdentity(volatile)`". A slot mismatch found at construction is also a
terminal binding failure that blocks the node.

In-process, an input that requires nothing is unkeyed, so the graph never
refuses an undeclared keyed input on its own; only the Host's subscriber
check refuses one.

### Bootstrap edges have their own checks

A bootstrap edge connects a provider's bootstrap output to a subscriber's
bootstrap input ([bootstrap ports](#bootstrap-travels-over-bootstrap-ports)).
`check_bootstrap_edge` compares:

| Fact | Rule |
|---|---|
| Pairing | A provider that declares a pairing protocol (`BootstrapOutputDescription::pairing`) connects only to a source relay that offers the same `BootstrapProtocol`. A source whose coordination is `required` accepts only a paired provider. |
| Namespace | A provider whose records use the served source's namespace (`ElementNamespace::ServedSource`) needs exactly one served source: the subscriber itself when it is a source relay, otherwise the single producer of the subscriber's data inputs (`served_source`). |
| Element identity | A provider that declares an `ElementIdentity` must match the served source's declared identity. |
| Completion | An input that accepts only `Quiescent` initialization refuses a provider whose completion is anything else, such as `Durable` (with watermarks and state). A relay's completion is resolved through the providers on its own bootstrap inputs (`relayed_completion`: quiescent with none, otherwise the weakest of them). |

When the subscriber is a source relay, the provider's completion must also be
acceptable to every subscriber that source already serves, so a mismatch is found
by whichever edge binds last.

## Scheduling, readiness and lifecycle

### Owned tasks and independent query work

Processing, lifecycle and control work, and supported resource
operations run in graph-owned Tokio tasks. The controller observes their
completions rather than polling their business futures inline. Graph-owned task
and result registries outlive cancelled waiters and the controller future until
cleanup joins the work. Mutable operations on one instance remain serialized.

Configured queries use these same per-component tasks, not private graph drivers.
On a multithreaded Tokio runtime, independent queries and other
components can run on different workers. Current-thread operation remains
supported but gives no CPU parallelism. A transaction container's inner steps
stay within its one transaction and runner. Measured capacity still depends on
contention, work size and transport.

See [`execution.rs`](../src/graph/engine/execution.rs) and
[`resource_tasks.rs`](../src/graph/engine/resource_tasks.rs) for
retained task and result ownership. Initial factory deployment is
dependency-aware. Factory and provider preflight, pipe construction, in-place
reconfiguration, superseded resource metadata and destruction of retired objects
use retained task boundaries too. A retirement failure fences the affected
replacement before construction or activation; cleanup success cannot clear
generation damage.

Scoped force validates the complete resource domain before interrupting anything
and joins the processing and control work it reports as interrupted. A selected
member that never started, or is already quiesced, can still have an idle
graph-owned peer-control observer. Force does not report that observer as
interrupted or wait for it to end; it stays owned for later lifecycle use and is
joined when the graph is disposed. Both runtime flavors protect this case in
[`task_execution.rs`](../tests/lifecycle/task_execution.rs).

Successful force cleanup does not repair a damaged generation, and recovery
retirement must still reject it. Reconstruct a fresh owner from the accepted
configuration and recover the producer before changing its output bindings;
construction alone is not recovery. Drasi Server's held-Handled reaction tests keep
pending output through that sequence instead of aborting handling under a
successful graceful-stop claim.

Awaited reconciliation phases service the same bounded command dispatcher.
Reservations reject conflicting structural changes while disjoint lifecycle
operations continue. Resource reservations include exact provider aliases and
use weak identities, so they cannot keep retired storage alive. Resource and
plugin notifications are generation-fenced and deferred until reconciliation
finishes, keeping only the latest notification of each kind per registered
component. This prevents an inventory update from invalidating, or being
overwritten by, an owned preflight.

[`engine/controller.rs`](../src/graph/engine/controller.rs) manages
active operations and their completions. `NodeWorkBudget` in
[`engine.rs`](../src/graph/engine.rs) bounds continuously ready work per
poll and requeues the **node's** waker; suspension resets the budget. This stops
a ready producer or a timer burst from monopolizing its runner and executor
worker, without adding periodic yields to paths already waiting for I/O. It is
not a budget around arbitrary service or plugin code and cannot preempt a
component that never yields.

The [query responsiveness tests](../tests/queries/query_responsiveness.rs)
and [graph dataflow tests](../tests/graph/graph_dataflow.rs) help when
changing fairness, continuation or fan-in behavior.

### Idleness is not exhaustion

A source with no current event must wait in `next`, not return `None`. `None`
means true exhaustion and lets downstream draining finish. A stopped or failed
source is not automatically an exhausted source.

Continuous models can request timer wakeups without receiving input, and pending
continuations run before another input is processed. This lets a merger drain
buffered events even after finite sources end. Keep those paths in `run_node`
when changing its receive loop: "no input ready" does not always mean "no work
remains."

### Declaration, construction and readiness are different facts

An accepted declaration reserves an identity and stays visible even when
construction fails. A constructed component may still be waiting for required
connections or readiness. A start hook can finish before an asynchronously
starting plugin is ready.

The graph therefore tracks creation state (`RealizationState`), execution state
(`ComponentLifecycle`) and health (`ComponentHealth`) separately. Do not treat
"the graph is running" as "every component is healthy," or a successful
addition as a successful startup. A caller's failure to construct a supplied
object stays outside graph registration.

Strict construction rejects cycles, role, port and schema mismatches and unmet
connection capabilities before execution. Valid declarations can keep
unresolved dependencies until they arrive. This lets a live system describe an
incomplete intended topology without pretending that it is already executable.
Declared facts are compared as well (see
[Component descriptions](#component-descriptions-and-connection-checks)).

**Case: late dependency versus invalid configuration.** A query declared before
its named producer exposes the missing producer as a `DependencyWait`, such as
`DependencyWait::ComponentName`. When that producer arrives, the graph resumes
construction and resolves its primary port. `ObservedComponent::waiting_for`
lists every missing prerequisite and `waiting_reason()` explains them in one
sentence; explicitly stopped components and those with auto-start disabled stay
stopped when the prerequisites arrive. A malformed identifier, an
incompatible schema or an ambiguous multi-output producer is instead a
validation failure; waiting longer or constructing again cannot fix the
definition. Do not convert such failures into dependency waits.

The creation, start and query-ready waits answer different questions:

| Wait or observation | Establishes | Does not establish |
|---|---|---|
| `ComponentHandle::wait_created` | The requested generation was constructed and published coherently | Required connections, activation or initial query state |
| `ComponentHandle::wait_started` | That generation reached its running or activation boundary | Queue drain or subscriber completion |

The registry publishes public configuration and read facets together with
observed state. A private observation that arrives earlier must not release a
public wait. Dependency notifications preserve disabled auto-start and explicit
stops; they do not grant a fresh start request. A reaction started against an
explicitly stopped query fails promptly with `DependencyStoppedError` instead of
waiting for its startup deadline.

**Case: a stopped wait is cancelled.** A caller starts a query whose input is
missing, then stops it and drops its readiness wait. Dropping the wait must not
own or erase the declaration, and a later arrival of the source must not undo
the explicit stop. Conversely, dropping a caller while an accepted stop joins a
worker must not lose that join. The graph keeps the operation and reports its
outcome through the same generation-fenced state.

Readiness and neighbor notifications use separate bounded control channels, so
they need not wait behind a full data pipe. Components can address connected
neighbors only. A definition entry's `waitForSubscribers: true` makes a
component wait until the components that read its output are ready before it
produces. Requiring readiness on both sides can still prevent a successful
startup; a deadline reports the failed startup but does not repair a cyclic
readiness protocol.

[`lifecycle.rs`](../src/graph/component/lifecycle.rs) defines the state model
and [`control.rs`](../src/graph/control.rs) the control-message rules.
The controller's `begin_start`, `advance_start` and `complete` paths connect
them. Use the [addition and control tests](../tests/reconciliation/addition_control.rs)
when changing acceptance, readiness or reported failures.

### Six lifecycle hooks with typed contexts

Every `Component`
([`component/contract.rs`](../src/graph/component/contract.rs)) implements six required
hooks; there are no default no-ops. Each hook receives a typed context from
[`hooks.rs`](../src/graph/component/hooks.rs) holding an `OperationScope`: an
operation ID that stays the same across retries of one operation, the component
ID, the construction generation, an optional deadline and a cancellation token
that belongs to this operation only. A deadline is when the graph stops waiting;
its expiry is neither completion nor rollback.

| Hook | When the graph calls it | Contract |
|---|---|---|
| `initialize` | Once per object, after mandatory bindings and before the first start | Sets up instance-lifetime resources. A failure or cancellation retires the object with `DisposeReason::InitializationFailure`; it is never retried on that object. |
| `start` | For each activation | Starts owned work before processing begins. A failed or cancelled start is settled by `stop`. |
| `pause` | At a graph-coordinated boundary, such as a Pause-boundary update | Gates independently owned processing while the activation continues. A component that cannot pause returns `unsupported`, never a silent success. |
| `resume` | After a completed pause | Continues without a new activation or initialization |
| `stop` | To end an activation | Joins activation work, including a partial start; the object stays restartable. `StopMode::Drain` completes in-flight work (shutdown, Stop-boundary updates); `StopMode::Abort` cancels promptly (failure recovery, forced retirement). An interrupted wait is not completed cleanup. |
| `dispose` | Once, at final retirement, after activation cleanup | Releases instance-lifetime resources. `reason()` is `Shutdown`, `Removal`, `Replacement` or `InitializationFailure`; `intent()` is `Preserve` or `Erase`, and shutdown and initialization failure never erase. `Replacement` with `Erase` is a Reset: the component's own state goes, and what the graph keeps for it stays. With `Erase`, erase only state this generation owns, do it first, and keep it idempotent: a failed dispose is retried with the same reason and intent (`attempt()`). Success is final. |

`passive_component_lifecycle!` implements all six hooks as successful no-ops for
components that own no instance or activation work, except that `dispose`
refuses `Erase`. Its pause succeeds immediately, so a component using it must not
run independent workers that produce output while paused.

A hook reports a classified failure with `LifecycleError`, which carries a
`FailureKind` from the one failure taxonomy (`transient`, `permanent`,
`configuration`, `authentication`, `resetRequired`, `unsupported`,
`cancelled`). A plain `anyhow::Error` converts with the kind `failure_kind`
finds in its chain, and `permanent` when it finds none, so `?` keeps a
failure permanent unless something in the chain classifies it. The graph
retries only `transient` and `cancelled` failures on the same owner; every
other kind, a panic and an interruption are terminal
(`operation_failure_disposition` in `lifecycle.rs`). Live configuration updates are separate from these hooks;
see [Live updates](#live-updates-assess-then-apply-at-a-boundary).

The plugin SDK's `PluginComponent` has the same six hooks. Its `StartContext`
also carries resolved activation credentials (`credentials()`,
`take_credentials()`) and, for a source, `fresh_start()`; its `DisposeContext`
carries credentials for an erasing dispose. Both `StartContext`s carry
`output_sequence_floors()`: the last sequence each output port has carried in
this process, which the graph tracks per port and keeps across stop, start and
a replacement on the same stream. A producer that restarts its numbering, such
as a memory continuous model opening a new epoch, emits above it, so the port's
sequences keep strictly increasing. They also carry `output_incarnations()`,
the incarnation the graph assigned each output port (see
[Incarnations](#incarnations-order-an-outputs-numberings)); a component never
chooses one. The Host's proxy translates the
in-process contexts into operations. The
[object lifecycle tests](../tests/lifecycle/component_object_lifecycle.rs) and
[runtime lifecycle tests](../tests/lifecycle/runtime_lifecycle.rs) cover the
hook order and retirement.

### Pausing waits for every worker to reach a boundary

A component whose workers read, write or emit on their own must make `pause`
mean that none of them is doing so. The shared mechanism is
[`drasi_contracts::pause`](../../components/contracts/src/runtime/pause.rs):

- the owner holds a `PauseControl`, and each worker takes a `PauseGate`;
- `PauseControl::pause(deadline, cancellation)` returns only after every live
  gate has acknowledged the current request at a boundary its worker chose;
- each request has an epoch, so an acknowledgement left from an earlier pause
  never satisfies a later one, and a dropped gate counts as settled;
- on cancellation (`Cancelled`) or expiry (`Retryable`), the request is
  withdrawn and the workers keep running;
- admission paths that refuse work while paused, such as a REST handler, watch
  `requests()` without acknowledging.

Pausing an activation that is already stopping fails terminally. The SDK's
`ActivationScope` wraps this for components: each worker takes a gate,
and `pause(&ctx)` and `stop(&ctx)` honor the hook's deadline and cancellation.
When the deadline passes, `stop` keeps the unjoined workers and returns a
retryable error, so a retried stop joins them; a worker that failed or panicked
makes `stop` fail terminally once all are joined.

### Owned workers report failures between operations

A component that runs its own workers, such as a listener or a replication task,
returns a `WorkerFailures` from `Component::worker_failures`. Its
`wait()` completes with the first failure of the current activation. While the
component processes, the graph waits on it beside the processing loop, so a
failed worker fails the node promptly as a retryable `Processing` failure, and
withdraws its readiness, even when no operation is in flight. The graph drops
the wait at every operation boundary, so an implementation must be
cancellation-safe and must still report a failure that happened while nobody was
waiting. The default, `None`, means such failures surface only through the
component's operations.

Components get this automatically for workers registered through
`drasi_contracts::workers`: the SDK records a panic in such a
worker, and the Host waits on a separate worker-failure operation. A worker
panic fails the activation; unlike a panic inside an operation, it does not
quarantine the instance. See the
[worker-failure tests](../tests/lifecycle/worker_failures.rs).

### Returned failures belong to nodes, not the controller

`GraphError::failure_disposition` is the common classification policy.
`ComponentOperationError` carries an explicit disposition and the original typed
cause through `anyhow` context. Recognized transient I/O is retryable;
unclassified errors, invalid output or protocol, corruption, failed rollback,
uncertain acceptance or acknowledgement and partial fan-out are terminal.
Retryable means eligible for recovery. It does not prove rollback or permit
reuse of an owner whose transaction or cleanup is fenced.

A returned component error leaves its generation failed and inspectable.
Independent branches and management continue. Both `run()` and an automatically
started scope keep failed nodes; `start()` completes naturally only when finite
work ends without remaining failures. Observe the failure or await a lifecycle
report rather than expecting `GraphRun` to end on a node error. Explicit stop and
start, or reconstruction, remain subject to cleanup and recovery checks. No
implicit retry restarts an unchanged terminal failure.

Managed reconciliation attempts a retryable member at most once per explicit
reconciliation request, and there is no background reconstruction scheduler. A
running reaction that is retrying a delivery in place is excluded: it recovers by
itself ([Reaction delivery failures](#reaction-delivery-failures)). `DeliveryRunner`
makes one attempt per delivery; retries belong to the reaction's node.

Control-handler errors are recorded with `FailurePhase::Control` and degraded
health. The inbox is rearmed so a rejected custom message cannot disable later
requests. Graph-generated readiness and availability notices use a separate
latest-state slot per connected peer, direction and category, so a full custom
queue cannot suppress them; they are not an event history. Public command
fan-out reserves every recipient atomically or accepts none. Rebinding and
replacement invalidate both kinds of stale message.

**Panics quarantine a generation.** A `ComponentPanic` or `ComponentInterrupted`
cause damages its generation. The component slot keeps the first damage cause
(`quarantine` in [`engine/controller/instance.rs`](../src/graph/engine/controller/instance.rs)) and reports it from every later
operation. The graph keeps the instance for diagnosis and cleanup, refuses to
restart the same generation and requires reconstruction; successful cleanup does
not clear the damage. `ApplyError::Damaged` from an update quarantines the object
the same way. In a plugin library, the SDK's per-instance `PanicState`
quarantines the instance after a panic inside one of its operations, and later
operations report `PANICKED`. SDK `PANICKED` results keep that marker through
normal, transactional, delivery and bootstrap Host calls. A start completion that
races a control panic takes the local quarantine path and never unwinds the
controller. This does not isolate native aborts or memory faults, and it does
not cover every synchronous callback.

### Stale work cannot act on a replacement

Several identities solve different races. A graph revision identifies the
declaration being changed; a component generation identifies the constructed
instance; an operation epoch identifies one operation on that instance.
Connections also have binding generations.

For example, a slow readiness callback from generation 7 must not mark a
replacement generation 8 ready. A completed stop from an earlier operation must
not finish a newer restart request. `Operations::complete` checks the captured
generation and epoch before publishing the completion.

Quiescence pauses processing without running a fresh start hook. Stop runs the
cleanup needed for the component's supported restart behavior. Permanent
deprovisioning is a separate, explicit state-erasure operation. These are not
interchangeable ways to "make it inactive."

Component processing failures, invalid emissions and failed outgoing delivery
are recorded on the affected component; relationship policy decides the impact
on dependents. They do not by themselves end the graph controller or unrelated
runnable branches. Keep partial-acceptance information when one destination
accepted before another failed. Graph-driver or internal defects are a separate
failure boundary and can end a run; report them as such rather than conflating
them with a plugin failure. Keep phase, generation and typed cause instead of
reducing every outcome to one status string. Instance-wide stop and shutdown are
described in
[Stopping and shutting down an instance](#stopping-and-shutting-down-an-instance).

## Reaction delivery failures

### One failure model for every reaction

A reaction's `handle` (or `handle_batch`) can fail because the destination is down,
throttling or rejecting content. Every reaction node applies the same model, in
[`engine/reaction_delivery.rs`](../src/graph/engine/reaction_delivery.rs) and
[`engine/reaction_batching.rs`](../src/graph/engine/reaction_batching.rs). Every
reaction, batching or not, keeps its unacknowledged inputs on the instance lease, so
a failed input survives cancellation of the processing future and can be
delivered again in place. The developer guide's
[Handle delivery failures](developer-guide/README.md#handle-delivery-failures)
shows the model from a reaction author's side.

A reaction classifies a failure by putting a `DeliveryFailure`
([`failure.rs`](../../components/contracts/src/delivery/failure.rs))
anywhere in the error chain:

| Constructor | Class | Graph action |
|---|---|---|
| `DeliveryFailure::transient(e)` | `Transient` | Retry the same input |
| `DeliveryFailure::transient_after(e, delay)` | `Transient` with a retry-after hint | Retry the same input, waiting at least the hint (capped at 600 seconds) |
| `DeliveryFailure::permanent(e)` | `Permanent` | Apply the reaction's declared `PermanentFailurePolicy` |
| `DeliveryFailure::skipped(e)` | `Skipped` | The reaction already recorded the skip with its destination-side progress, atomically; treated as permanent |
| Plain error with no `DeliveryFailure` | Transient | Retry the same input |

Some failures mean the activation itself can no longer deliver. A panic
(`ComponentPanic`), an interruption (`ComponentInterrupted`) or a
`LifecycleError` of a kind that is not retried (anything but `transient` and
`cancelled`) fails the node instead of being retried (`classify` in
`reaction_delivery.rs`).

### Retrying in place

A transient failure keeps the input and retries it after a backoff
(`reaction_delivery::backoff`). The ceiling starts at 200 ms and doubles with each
attempt up to 30 seconds; each wait is a random time between half the ceiling
and the full ceiling, so retrying reactions do not synchronize. A wait is never
shorter than the destination's retry-after hint, which is capped at 600 seconds.
Pause and stop end the wait at once without acknowledging the input; after a
pause, the retained input is delivered first when processing resumes. Retries
continue until delivery succeeds or the component stops; there is no attempt
limit.

While a reaction retries, the controller publishes, through the graph's metadata
notification and without an extra task:

| Field of `ObservedComponent` | Value while retrying | After the input is delivered |
|---|---|---|
| `lifecycle` | `Running` (unchanged) | `Running` |
| `health` | `Degraded` | `Healthy` |
| `failure` | The last error, as a retryable `FailurePhase::Processing` failure | Cleared |

Reconciliation does not restart a running reaction that is retrying; it recovers by
itself.

### Permanent failures follow the declared policy

A reaction declares its policy in its description
(`ComponentDescription::with_permanent_failure`); plugins expose it as their
`onPermanentFailure` setting. An undeclared policy is `Stall`.

| Policy | Effect |
|---|---|
| `PermanentFailurePolicy::Stall` | Logs an error and records a terminal processing failure; the node fails and delivers nothing more until an operator acts |
| `PermanentFailurePolicy::Skip` | Logs a warning, acknowledges the input, moves on and increments `ObservedComponent::skipped_inputs` |

When a permanent failure comes from a batch of several inputs, the node first
delivers those inputs one at a time (`settle` in `reaction_batching.rs`), so that
only the input that can never be delivered is subject to the policy.

### Delivery runners and handlers

The opt-in `DeliveryRunner` ([`delivery.rs`](../src/graph/delivery.rs))
records exact input identity and content before destination work and advances
only the completed prefix of operations. It makes one attempt per delivery and
leaves retries to the reaction's node. A failed, cancelled or uncertain operation
never lets later operations run. Only an external handler's settled skip
(`DeliveryFailureClass::Skipped`, recorded with the destination's own progress)
counts as completed; the runner then reports the input as a permanent
`DeliveryError::Skipped`, and the node applies the skip policy.

Because an unclassified error is retried, a reaction must classify content
rejections as permanent, or it will retry them forever. Callbacks and handlers
that the node retries must be idempotent for the same input. The
[reaction delivery-failure tests](../tests/pipes/reaction_delivery_failures.rs)
and [reaction batching tests](../tests/pipes/reaction_batching.rs) cover retries,
recovery, both policies and batch isolation.

## Query execution, bootstrap and scheduled work

### The runtime wraps the evaluator; it does not replace it

`drasi-continuous-model-query` handles graph input and output,
configuration, progress, recovery and publication through shared
`drasi-query-common` helpers. Its Host adapter binds the processing resources
and the ordinary read and catalogue facades. It is a separately loadable
continuous model, not a callback that asks the Host to evaluate a query.

DrasiLib's own `ContinuousQueryFactory` ([`query.rs`](../src/graph/query.rs))
is `QueryConfig` authoring and resource validation around a query plugin's
execution factory (its `QueryConstructor`); it evaluates nothing itself. The
in-process `ContinuousQueryModel` in the `fixture` module is the evaluator
DrasiLib's own unit tests use, and hosts never select it. `TransactionModel`
is only the linear transaction container, not a second query host or
execution mode.

| Concern | Owner |
|---|---|
| Parsing, matching, aggregation, temporal functions and evaluation | The Core evaluator |
| Query definition and fingerprint, execution settings, result projection and history, read and recovery helpers | `drasi-query-common` |
| Evaluator lifetime and query-specific processing | The query plugin's component |
| Provider lifetime, transaction gate, commit, rollback and cleanup | The Host or Core resource that owns the provider |
| Component tasks, routing, input and output binding, lifecycle | The graph |
| Committed deadline observation and physical clock controls | The query scheduling resource and its source |
| Subscriptions, reaction delivery and discovery | The graph's output catalogue and API facades |
| Loading, handles, bounded requests and serialization | The Host SDK and the plugin SDK and ABI |

Activation creates one evaluator through the Core `QueryBuilder`; bootstrap,
live input and due work all reuse it. Each processing operation binds the
Host's processing context for its own duration, and completion, failure or
cancellation revokes it, so a reader captured by one operation cannot act in a
later one. A persistent query releases its evaluator when it stops and rebuilds
it against recovered storage at the next activation; a volatile query keeps its
evaluator and indexes across a pause. Middleware registries stay inside the
plugin library that uses them: a Rust registry in the host process cannot cross
a library boundary. The query plugin depends on the plugin SDK and
`drasi-query-common`, never on `drasi-lib`.

The bridge to the engine is
[`core/src/graph/query_adapter.rs`](../../core/src/graph/query_adapter.rs).
`QueryExecution::try_build` binds the evaluator to the supplied resource
bundle. Evaluation uses [`QueryEvaluator`](../../core/src/query/evaluator.rs),
reached through the shared [query builder](../../core/src/query/query_builder.rs).
Cypher and GQL feed the same evaluation logic; the runtime has no private
implementation of matching, aggregation or change detection.

This gives a practical debugging split. Wrong matching or aggregation with a
correct input belongs in the evaluator and its indexes. Missing or repeated
input, wrong progress or bad publication belongs in the computation adapter or
runtime. Do not compensate for an evaluator bug by adding query-language logic
to `run_node`.

Follow the [indexed adapter](../../components/continuous-models/query/src/indexed.rs)
and [shared execution](../../components/query-common/src/execution.rs) from
input progress validation through the evaluator's pre-commit hook. That hook
stages result changes, materialized result rows and source checkpoints while the
index transaction is still open. The local result view is updated after a
successful commit. The projection answers "what are the current rows?"; the
outbox answers "which result changes can a subscriber replay?" They are not
interchangeable storage.

A query output's logical position also differs from its retry transport
position. The [shared query-output owner](../../components/query-common/src/query_output.rs)
restores unconfirmed output, assigns replay transport sequences and confirms
handoff. A crash after commit must replay output rather than evaluate the same
input again against already-updated state.

Use the [query fault tests](../tests/queries/query_faults.rs) and
[query recovery tests](../tests/queries/query_recovery.rs) when changing
these boundaries, not only happy-path result tests. For the data contract,
[`queries/queries.rs`](../tests/queries/queries.rs) covers direct
query-to-query chaining, including an aggregate corrected by a late input with
an older timestamp. The codec tests under
[`graph_codec`](../../components/contracts/src/wire/graph_codec) and in
[`query_codec.rs`](../../components/contracts/src/wire/query_codec.rs)
cover the canonical records and projection.

Accepted syntax is not an execution guarantee. `VariableLengthMatch` in the
[AST](../../query-ast/src/ast.rs) carries hop bounds that both parsers accept,
but the [shared query builder](../../core/src/query/query_builder.rs) rejects
quantified relationship patterns with `QueryBuilderError::UnsupportedFeature`
before constructing the evaluator. This includes fixed-looking quantifiers such
as `*1`, whose binding semantics are not implemented. Unquantified single-edge
relationships and fixed chains are supported. The separate matching reports in
[CW-13](computation-graph-remaining-work.md#cw-13) are investigations, not
evidence that variable-length execution is available.

<a id="mutation-integrity-uses-source-time"></a>

### Mutation integrity follows the admitted ordering policy

For `EventTime` input, the shared evaluator admits mutations by element identity
and `ElementMetadata.effective_from` (epoch milliseconds). This is not receipt
time, transport sequence, a property or the source-time merger's arrival policy.
Strictly older inserts, updates and deletes are skipped with a structured
warning that contains the identity and the incoming and stored timestamps.
Processing continues, and the query commits input progress even when no
result changes. Data published under `ProducerSequence`, such as another query's
result nodes, is admitted by the validated producer revision instead, so a
correction with an older business time still applies. Business times are never
rewritten.

Equal-time distinct changes follow admitted order, and an identical full element
is a no-op. `Insert` and `Replace` against an existing identity are a full-row
upsert: retract the old contribution before adding the new one, removing omitted
properties. `Update` sets every supplied property (null is a value), removes
only the names in `removed_properties` and leaves other properties unchanged. A
live identity cannot change between node and relationship; a typed error
rejects such a mutation. A deletion, including deletion of an absent element,
writes a source-time tombstone. A newer recreation clears it in the same index
transaction; an equal-time recreation follows the admitted-order rule.

Deletion frontiers use the `ResultOwner::ElementTombstone` namespace, not a
separate volatile map. They survive reconstruction, take part in rollback and
bypass caches that have no rollback hooks. There is no automatic frontier
garbage collection: one record per deleted identity remains until recreation or
an explicit state reset. Safe pruning needs a source watermark or retention
contract; elapsed wall time is not sufficient.

Query configuration fingerprints include input endpoint selection, the result
label, the execution mode and shared mutation semantics. Raising transaction
admission limits does not change grouped processing semantics or require
resetting committed state. Input and middleware order remain meaningful; label
sets and join declarations are canonicalized. Capacity and startup settings
alone do not change processing identity. Both assembly paths share this
configuration and fingerprint. Incompatible stored identities fail as
`ConfigurationChanged`, with no automatic migration. An explicit reset or
rebootstrap must still preserve pending delivery obligations. Changing source
clocks, or correcting a value with an older timestamp, needs an explicit
upstream ordering policy, not a bypass of the guard.

The [mutation integrity tests](../tests/queries/mutation_integrity.rs)
exercise RocksDB rollback and reopen, input checkpoints, independent result
models and rejection of incompatible stored identities.

### A source transaction is more than a vector of changes

An ordinary batch keeps its per-change evaluation behavior. An explicitly
complete source transaction carries framing, identity, a commit position and
admission limits. `SourceTransactionBuilder` cannot publish an unfinished or
failed assembly. It produces **one graph-change envelope containing ordinary
operations plus a checked completeness marker**, not a special transaction
record or a different graph-data schema. The query must opt into
complete-transaction processing and atomic publication.

The engine evaluates the group under one transaction and consolidates its final
row changes. For example, moving value between two records need not expose an
intermediate total that exists only halfway through the source transaction.
This boundary ends at that query's publication; it does not update every
downstream query or external subscriber atomically.

Read the shared
[`transaction.rs`](../../components/contracts/src/source/transaction.rs)
for framing and limits, then `evaluate_source_transaction` in the Core adapter
and [`transaction_projection.rs`](../../core/src/query/transaction_projection.rs)
for result consolidation. The
[source-transaction tests](../tests/transactions/source_transactions.rs) cover
incomplete input and final-result semantics.

### Bootstrap establishes a cut between snapshot and live input

Bootstrap is not "insert some initial rows." The provider must establish
subscription readiness, load the snapshot and identify the source positions from
which live or replayed input continues without a gap.

The subscriber-scoped bootstrap contract (`SubscriberBootstrapProvider` in
[`query/bootstrap.rs`](../src/graph/query/bootstrap.rs)) separates
preparation, snapshot streaming and completion watermarks. Initial rows can load
incrementally; the completed-bootstrap marker and final source boundaries commit
only when the handover is complete. A partial load stays incomplete. No marker
for one source may invent a checkpoint for another source with no saved
progress.

Some connectors need external initialization, such as creating a capture
resource. The borrowed `BootstrapState` service stores bounded initialization
intent in the query's transaction domain before those effects begin. The final
handover state commits with the completion marker and watermarks. It survives an
explicit query reset, so unfinished connector work can be recognized, but
deprovisioning removes it.

The query plugin's recovery
([`query-common/src/recovery.rs`](../../components/query-common/src/recovery.rs))
applies this boundary. Dropping a snapshot stream requests cancellation, but
query cleanup must still await the provider's `stop` before releasing storage.
The rows are not one fictitious source transaction.

Completed bootstrap is reused when the recovery contract permits it; a clean
restart does not always rescan. `has_pending_snapshot` requests an additional
prepared snapshot, for example for an ordinary subscription without a
checkpoint. In-process providers default it to false; durable providers
implement it explicitly. Initial bootstrap and explicit reset request a snapshot
regardless. Generic output inputs refresh volatile views as described in the
[chain startup case](#a-query-chain-needs-a-starting-view-as-well-as-a-live-edge).
Preparation permits one snapshot and keeps cleanup ownership across
cancellation.

### Bootstrap travels over bootstrap ports

In the graph, bootstrap travels over its own ports and edges, separate from live
data. A port's `PortKind` is `Data` or `Bootstrap`. Bootstrap ports may stay
unconnected, never take part in data admission or live delivery, and connect only
to other bootstrap ports. Their conventional names are `bootstrap` for the input
and `snapshot` for the output (`BOOTSTRAP_INPUT_PORT`, `BOOTSTRAP_OUTPUT_PORT`).

| Component | Bootstrap ports |
|---|---|
| Bootstrap provider (`ComponentRole::BootstrapProvider`) | One `snapshot` output and no data ports |
| Source | A `bootstrap` input for its provider and a `snapshot` output for its subscribers; every source has both |
| Query | A `bootstrap` input and a `snapshot` output |
| Continuous model | A `bootstrap` input when it declares provider-driven initialization; a `snapshot` output when it registers output snapshots |

**Sessions are addressed.** A subscriber asks each producer connected to its
bootstrap input for one snapshot by sending a typed `BootstrapRequest` control
notification upstream. The request carries a session ID, the subscriber and its
origin, the ports of the edge, whether the subscriber is persistent, any saved
state, whether it resumes, and the labels the subscriber reads. The producer
replies only on the bootstrap edge to that subscriber
([`BootstrapPorts`](../src/graph/bootstrap/ports.rs)): a begin marker,
the records, optional `State` markers from durable providers, and exactly one
complete marker (with handover watermarks and optional completion state) or
failed marker. Every marker carries the session ID, so a subscriber ignores data
from sessions it no longer waits for. A session reports at most 256 watermarks.
The protocol is in
[`session.rs`](../../components/contracts/src/bootstrap/session.rs).

[`bootstrap.rs`](../src/graph/bootstrap.rs) has four parts:

- `PipeBootstrapProvider` is the subscriber side. It implements
  `SubscriberBootstrapProvider` over the connected bootstrap inputs, so queries
  and continuous models keep their prepare, snapshot and complete lifecycle and their
  query-owned completion state. It drains inputs one at a time, because holding
  one producer's session while waiting for another can deadlock producers that
  serve one session at a time. A persistent subscriber saves each producer's
  completion state and returns it with its next request to that producer.
- `BootstrapProviderComponent` is a `BootstrapProvider` node. It serves
  each session from a fresh `SubscriberBootstrapProvider` for the origin
  subscriber.
- `BootstrapRelay` is the source side. It forwards each downstream request to
  the provider on the source's own bootstrap input, relays records and failures
  back, and completes with the source's **handover boundary**, the live stream
  positions that the snapshot covers, plus the provider's completion state.
  Without a provider it completes an empty session with the boundary. It defers
  requests that arrive before the source's activation has bound its provider
  input, so a subscriber that starts first cannot complete an empty bootstrap.
- `BootstrapSnapshotServer` serves a component's committed output snapshot, such
  as a query's results, on its `snapshot` output. The completion carries the
  output cursor as its watermark and no state.

**First start and late subscribers.** On its very first start, with no saved
live position (`StartContext::fresh_start` in the SDK), a source calls
`hold_live` and delivers live changes only after the first relayed session
completes. Subscribers added later get their own session and boundary while
live changes continue, and skip the live changes their snapshot covers. A
returning persistent subscriber that is behind its source catches up through
the same session (see [Catch-up requests](#catch-up-requests)).

**Restart.** A volatile subscriber rebuilds its whole view, including deletions
(`BootstrapPreparation::RefreshVolatile`). A persistent subscriber that completed
its bootstrap reuses its state and resumes only the producers it saved state
for, such as a paired source's live boundary; a resumed session must produce no
records. A query's snapshot completion saves no state: a persistent query
that reads another query resumes through its data connection instead (see
[chained persistent queries](#chained-persistent-queries)).

**Local providers.** A subscriber bootstraps either from its inputs' `snapshot`
outputs or from exactly one local provider connected to its own `bootstrap`
input. A local provider (`bootstrapProvider` in query configuration,
`Query::with_bootstrap_provider` in Rust) is exclusive: the query never asks its
inputs, and bootstrap must be enabled. A provider that uses its served source's
namespace needs exactly one served source
([bootstrap edge checks](#bootstrap-edges-have-their-own-checks)).

**Labels.** Queries send the labels they read in `BootstrapRequest::labels`,
derived from the query text and inputs, or no labels when middleware can rename
them. Relays forward the labels unchanged, and providers select by them.

**Assembly.** Ordinary pipelines create bootstrap edges from `bootstrapProvider`
and from inputs that expose a bootstrap output; other inputs use
`OutputBootstrapProvider` ([`pipeline.rs`](../src/graph/query/pipeline.rs)).
Bootstrap edges use a small bounded pipe (64 envelopes), keeping provider memory
proportional to one batch. A query can also have a provider attached as a
resource (`with_bootstrap`). When it has both, the query combines them in a
`CompositeBootstrapProvider` with the children `inputs` and `bootstrap-edges`.
The [graph bootstrap tests](../tests/recovery/graph_bootstrap.rs) and
[bootstrap binding tests](../tests/recovery/bootstrap_binding.rs) cover
sessions, relays, late subscribers and restarts. The developer guide shows how an
application chooses these paths in
[Choose where a query's initial data comes from](developer-guide/README.md#choose-where-a-querys-initial-data-comes-from)
and [Connect a bootstrap provider](developer-guide/README.md#connect-a-bootstrap-provider).

### Reading an output's current state

Any output port can be asked for its current state. `OutputHandle::current_state`
([`output/catalogue.rs`](../src/graph/output/catalogue.rs)) reads the output
once: it returns a point-in-time view, completes and releases its session. It
neither subscribes nor moves an existing subscriber's progress, and it works
whether or not the component bootstrapped at startup.
`current_state_and_follow` captures the baseline and protects the live suffix
after it in one provider operation, before any record is scanned or spooled;
the caller takes the follow lease only after the baseline has reached its end.
If the baseline includes change 40, the subscriber still receives 41 and 42,
even when the producer committed them while the scan was running.

What the read returns depends on the output, not on the caller:

| Output | Current state |
|---|---|
| A query's or stateful continuous model's materialized output | A consistent read of its committed output at its own cursor |
| A stateless continuous model on a single input | Its upstream view passed through the same transformation as live changes, so the rows are the transformed ones; the model stores no copy |
| A source with a bootstrap provider | The provider's point-in-time read of the external store |
| An output with no snapshot provider | `Absent`. An empty view is a successful read with no records; a missing provider is not an empty view |

The view travels as ordinary `ChangeEnvelope`s in the port's schema, each a
batch of full `Added` operations, bounded by item count and encoded bytes. There
is no separate bootstrap record schema. Completion and the cut are session
metadata, not records. An input's `policy.stateTransfer` chooses the transport:
`stream` (the default) or `{temporaryFile: {maxFileBytes}}`. With a temporary
file, the sending end writes the whole captured view through the port's codec
and hands over a reference only once the file is sealed; the receiving end
validates it and reads it back in bounded batches. Neither component sees a
path, and the file is not a recovery checkpoint. A truncated, corrupt, stale or
over-limit file fails the read; it never installs a partial view.

A slow loading subscriber does not stall the producer or its other
subscribers: its session has its own retention budget, and exceeding it fails
that subscriber's start, naming the edge and the budget, while the others
continue. A subscriber that needs one consistent cut across its state-bearing
inputs declares it with `ComponentDescription::with_shared_input_cut`; binding
then refuses two independent snapshot inputs before either scan starts. Inputs
without that declaration get a cut per input, not a global snapshot.

Every stateful continuous model, a query included, runs on the plugin SDK's
[`continuous_model`](../../components/plugin-sdk/src/continuous_model.rs)
runtime: storage, configuration identity, producer epoch, committed input
progress, bootstrap, restart replay, rebuild and the materialized output with
its readers are shared, and an implementation supplies only how a batch
updates its state and which output changes it produces. With `autoReset`, when
retained history is insufficient on its single graph input and a dependent
follows its output, the model can rebuild from a new view of the **same
producer epoch**: it stages at most 1,024 batches or 16 MiB privately
([`rebuild.rs`](../../components/plugin-sdk/src/continuous_model/rebuild.rs)),
then installs the rebuilt state, the new cut and one keyed difference against
its old output in a single output transaction before anything is published. If
the scan, binding or transaction fails, the old state stays intact; Strict
reports the gap. A changed producer epoch, several inputs, a non-atomic store,
input middleware or source-transaction processing does not get this path.

| Behavior | Evidence |
|---|---|
| First start, a late first input, stream and file reads | [Graph bootstrap tests](../tests/recovery/graph_bootstrap.rs), [materialized middleware chain](../../components/host-sdk/tests/query_plugin/materialized_middleware.rs), [state transfer](../src/graph/runtime/tests/output_catalogue/state_transfer.rs) |
| A shared input cut is refused or granted at binding | [Bootstrap binding tests](../tests/recovery/bootstrap_binding.rs) |
| Restart replay, history gaps and rebuild for a running dependent | [Durable chain](../../components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain.rs) and its [rebuild crash cases](../../components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain/rebuild_crash.rs) |
| Subscribers join and leave a running producer | [QoS late subscribers](../tests/pipes/qos_late_subscribers.rs), [port-view catch-up](../src/graph/engine/port_progress/tests/catch_up.rs), and the PostgreSQL, [MySQL](../../components/host-sdk/tests/mysql_components/subscribers.rs), [SQLite](../../components/host-sdk/tests/sqlite_components/components/coordinated/subscribers.rs) and [SQL Server](../../components/host-sdk/tests/mssql_components/subscribers.rs) subscriber cases |
| One-shot reads of a provider-backed source | [SQLite components](../../components/host-sdk/tests/sqlite_components/components.rs) and the [PostgreSQL/HTTP test](../../components/host-sdk/tests/postgres_http_bootstrap.rs) |
| Paired external stores across process exits | [Paired crash cases](../../components/host-sdk/tests/paired_crash.rs) |

<a id="paired-bootstrap-borrows-the-sources-actual-engine"></a>

### Paired bootstrap borrows the source's engine

Some database sources take the initial snapshot with the same engine that reads
their live changes, so the snapshot and the live stream share one consistent
cut. Pairing is declared. The source's description offers a coordination
protocol (`ComponentDescription::coordination`, a named and versioned
`BootstrapProtocol`), and the paired provider's bootstrap output requires the
same protocol (`BootstrapOutputDescription::pairing`). The PostgreSQL,
MySQL, SQL Server and SQLite sources implement pairing, and each database names its
protocol in its `*-common` crate.

A coordination-capable source declares
`HostServices::bootstrap_coordination` together with `source_progress`. The
Host creates the library's coordinator, a `PluginSourceBootstrapResource`, from
the source's own port view through the library's `bootstrap_coordination`
extension (`drasi_plugin_bootstrap_coordination`),
and keeps it for the source's lifetime. The coordinator constructs the source
with the same view, and serves any subscriber the graph found on the source's
edges with that subscriber's actual progress owner
(`QuerySourceProgress::subscriber_progress`). There is no coordinator resource
to declare and no application database service.

Every bootstrap factory is registered as a `BootstrapProvider` component
factory. A paired provider node is connected to the source's `bootstrap` input,
and its `source_progress` dependency lists one progress resource per
bootstrapping query. For each session, the node opens a provider from the served
source's coordinator, bound to the requesting query's progress owner. The
source's ID, implementation, resolved configuration and instance and graph scope
must agree with the coordinator's. The provider uses the source's own settings,
selects only elements with the session's labels, runs through PREPARE, SNAPSHOT,
NEXT, COMPLETE and STOP, and keeps query-owned initialization state. The source
relays each session to its subscriber and adds its handover boundary.

`SourceBootstrapProgress` supplies the source's port view and its reader; that
reader stays active under the coordinator's lifecycle, including before the
live source is ready. `SourceBootstrapLiveProgress` is the source's separately
activated live binding. The Host checks owner identity, and the SDK checks that
the source and the provider return their negotiated views. Matching IDs or
paths are not enough. Constructors do no reads, subscriptions or network I/O.

Exported-instance ownership belongs to the SDK; worker, client, snapshot and
live leases stay in the database engine. Cleanup obligations survive dropped
handles in bounded state records without owner-reference cycles. A failed or
cancelled START or STOP cannot authorize a new source or provider. A stopped
provider can be superseded while its old handle remains, but only after the
replacement's construction and reader and scope validation succeed; a rejected
replacement leaves the original usable, and a retired old handle cannot restart
or cancel the replacement.

See the [SDK coordination contract](../../components/plugin-sdk/src/bootstrap/coordination.rs),
[exported lifetime guards](../../components/plugin-sdk/src/export/bootstrap_coordination.rs),
[Host coordinator](../../components/host-sdk/src/plugins/bootstrap/coordination.rs),
[Host provider node](../../components/host-sdk/src/plugins/bootstrap/node.rs)
and the [bootstrap provider guide](../../components/bootstrap-providers/STANDARD.md).
Do not add a second database-specific export-token map that can retire the old provider
before SDK validation finishes.

<a id="composite-bootstrap-retains-the-actual-child-lifecycles"></a>

### Composite bootstrap retains each child's lifecycle

[`CompositeBootstrapProvider`](../src/graph/bootstrap/composite.rs)
combines 1 to 32 ordered, distinct provider resources for one query. Each child
validates the instance, graph and query scope, and children that carry recovery
state must share the same local progress owner. Neither same-named readers nor
the same provider under two resource IDs are valid substitutes.

The composite streams children through the snapshot interface without buffering
every snapshot. Its version-1 record namespaces optional child state by ordered
resource ID within the 65,536-byte initialization bound, so changed membership or
order cannot reinterpret a retained record. Completion state and at most 256
distinct watermarks enter the query's transaction; partial snapshots publish no
completed handover.

Preparation combines child outcomes in priority order: `ResetRequired`, then
`RefreshVolatile`, then `Ready`. A result other than `Ready` stops and rearms
**all** children before a retry, including siblings that returned `Ready`;
otherwise, for example, a memory PostgreSQL refresh combined with an
already-prepared HTTP child would violate that child's lifecycle. The
query's recovery policy still decides whether a persistent incomplete
initialization may be reset.

Cancelled streams and failed operations keep cleanup ownership until an awaited
stop succeeds. Retirement holds the children's leases, not sampled stopped
flags; a partial acquisition must resume the acquired children on rejection and
keep any unresolved cleanup. Do not replace this with a list of factory names or
release children when a caller stops waiting.

A graph query that has both a resource provider and bootstrap edges wraps them in
a composite (children `inputs` and `bootstrap-edges`). Direct Rust callers can
attach a composite with `with_bootstrap`; see the
[PostgreSQL/HTTP composition test](../../components/host-sdk/tests/postgres_http_bootstrap.rs).
This adds no execution ABI or envelope schema and does not turn an HTTP snapshot
into a durable or globally atomic snapshot protocol.

### Timer notifications do not own scheduled work

Temporal evaluation stores due work in the query's future queue.
`QueryScheduledSource` observes a read-only committed view and emits a hint that
work is due. It never removes the work itself.

The query transaction pops due work, evaluates it and commits its removal with
the resulting state and output. If a notification is lost, the work is still
stored; if one is duplicated, it cannot repeat a committed removal. If
evaluation rolls back, the due work must remain recoverable.

Scheduled hints have their own kind and transport progress and must not advance
live source checkpoints. They are identified by their control kind, never by a
reserved source name, so a real source named `__future_queue__` stays valid.
Source time, timer due time and the local time used to wait are distinct. Timer
sleeps periodically recheck the wall clock. The shared `CommittedSchedule`,
`FutureWakeup` and `PhysicalClock` types live in `drasi-contracts`.
Query test controls (`test-support` feature) fence due-work processing and
immediate output confirmation, not unrelated downstream effects.

Start in [`scheduling.rs`](../src/graph/query/scheduling.rs),
then the Core adapter's `evaluate_due_future` and the query's `on_wakeup`. The
[temporal-retraction scenarios](../../shared-tests/src/use_cases/temporal_retractions.rs) and
the scheduling cases in the [query fault tests](../tests/queries/query_faults.rs)
protect this ownership.

Continuous models other than Continuous Queries can negotiate `scheduled_processing` with indexed
processing, committed input progress and wakeups. The borrowed
`HostProcessingContext` requests, replaces, cancels, claims and completes
work, and `processing.scheduling().wakeup_source()` supplies the graph wakeup
hook. The mailbox, future queue and computation transaction remain the owners.
Only committed deadlines are observed, stale incarnation tokens are rejected, and
a successful claim needs explicit completion.

This service requires a complete atomic persistent bundle and process-restart
durability; RocksDB is the qualified backend, not no-op memory or an independent
non-atomic writer. The
[loaded scheduling fixture and restart cases](../../components/host-sdk/tests/scheduling/main.rs)
cover both Tokio runtimes. They do not establish the
[mixed application profile](computation-graph-remaining-work.md#cw-82) or
exactly-once external delivery.

## Reading state without running another query

A query's results, as a reaction reads them, are a presentation over the
query's own state. Generic
output readers extend that idea to any source, continuous model or query output that
supplies a provider. Reading never starts another evaluator, and offering a port
does not require a second materialized view.

### Choose the reader by the promise it makes

| Need | Interface | What not to infer |
|---|---|---|
| Future notifications only | A reaction connected to the output | That existing rows are loaded |
| Current query answer and live changes | A reaction with a snapshot input | Completed external effects |
| Generic snapshot followed by available retained history | `OutputHandle::catch_up` | A gap-free subscription to future output |
| Disposable generic current-plus-live view | `OutputHandle::snapshot_and_follow` | Crash-durable retention |
| Per-operation handling recovery | `DeliveryRunner` with a completion-capable handler | Whole-batch or remote exactly-once execution |

`ContinuousModelSnapshot` describes a continuous model's configuration and
status. `graph::QueryResultSnapshot` contains the current full result
nodes, the projector (dataset and label, present even when empty), the sequence
and the generation. The query's current row map answers "what is true now?" Its
retained outbox answers "which result changes remain available?" Their
capacities and lifetimes differ.

### Snapshot first is not automatically snapshot plus live

**Case: a viewer connects while output changes.** Reading rows and only then
subscribing loses updates between those two actions. A reaction's snapshot
input establishes its live input first, reads the starting state and skips the
overlap. A snapshot through logical output 42 already covers queued
outputs 41 and 42; the viewer installs that snapshot and cursor and starts
applying 43. Retained history can repair supported lag; missing history is an
error, not permission to ignore it.

Durable obligations, such as QoS journals and delivery runners, must not declare
`ObserverDelivery`.

The generic catalogue exposes independent per-port `SnapshotProvider`,
`ReplayProvider` and `SnapshotFollowProvider` registrations through
`Component::output_readers()`. None implies another or implies
persistence. A provider reads its own state; an output with no registered
snapshot must not appear as an empty dataset.

The `OutputCatalogue` resolves an `OutputHandle` for a selected source, query
or continuous model output. Components read it through their construction context
(a reaction's starting state and its `snapshots` binding); it is not a public
DrasiLib read path, and `DrasiLib::output_catalogue()` exists only with the
`test-support` feature. Each
successful read carries an `OutputCursor`: the `GraphProducerIdentity` epoch and
the committed logical sequence. Snapshots contain full records; replayed
envelopes carry current producer progress for that epoch. `NotReady`, `Gap`,
`EpochChanged` and `Retired` are typed failures. `catch_up` takes a snapshot and
replays after its cursor, detecting gaps and epoch changes; it does not keep
following later events.

`snapshot_and_follow(limits)` uses a follow provider to capture the snapshot and
an exclusive follow position together. The query opens its `OutputFollowHub`
lease under the same state lock as the snapshot capture and publishes committed
output under that lock. The hub keeps only the tail, not another copy of the
result table. Install the snapshot and cursor together before applying the tail.

### Follow leases are bounded and owned, not durable subscriptions

Each follow lease has a count limit, a byte limit on full encoded envelopes and a
non-renewing lifetime. Queries allow 64 active leases, each bounded by the
configured outbox capacity, 16 MiB and 300 seconds. A slow reader receives `Gap`
on overflow or `LeaseExpired` on expiry, without backpressuring the producer.
Dropping a lease releases its retention synchronously; cancelling `next` does
not consume an item. Stop, reset and replacement retire old leases.

**Case: a slow subscriber restarts.** A dashboard with an expired volatile lease
should take a fresh snapshot and rebuild its disposable view. A required durable
subscriber must instead resume its persisted cursor and follow the retained
output and recovery rules. Disconnecting that subscriber does not retire its
obligation. The first mechanism cannot provide the second one's restart
guarantee.

### Reader publication uses the same graph ownership rules

The graph captures providers at construction and reconfiguration and publishes
weak, generation-fenced references. Undeclared output ports fail registration;
changing registrations during processing damages the generation. Every read is
fenced again against the current publication, so an old handle cannot read a
replacement's state. Queries register over their existing output state and
outbox.

The catalogue holds registry and state watch receivers, not a command-capable
`GraphControl` or component owners. `ConstructionContext::output_catalogue()`
gives factories that read-only view. `resolve_component` captures primary-port
selection and providers from one publication; resolving them separately could
cross a replacement.

Start with [`catalogue.rs`](../src/graph/output/catalogue.rs),
[`query_output.rs`](../../components/query-common/src/query_output.rs),
[`query_state.rs`](../../components/query-common/src/query_state.rs) and
[`runtime/graph_query.rs`](../src/graph/runtime/graph_query.rs).
[Read transport limits](#output-read-services) are separate from
the in-process provider's limits.

## Stateful processing outside a query

### Input-local middleware trusts bindings, not event claims

Ordinary middleware selections identify the input pipeline they apply to.
Because a query can consume any producer's output, the immediate producer is not
necessarily the element's original source. `bind_inputs` captures the trusted
mapping from `(input port, stream)` to producer scope: an edge resolves to its
immediate component. Snapshot providers supply trusted origins too.

For example, `inventory -> normalize -> query` may still carry elements in the
`inventory` namespace. Query-local middleware for `normalize` must not be
selected by that namespace, or by an inherited annotation that claims a
different producer. Preserve element namespaces while selecting the pipeline
from the host-resolved binding. Follow `bind_inputs` and `evaluate` in the
query plugin's [`component.rs`](../../components/continuous-models/query/src/component.rs),
then the shared Core input scope.

### Standalone middleware retains the state needed to interpret changes

`MiddlewareModel` reuses the middleware registry and runner; it is not a
second implementation of unwind, mapping or relabeling. It can keep previous
elements so that state-dependent transforms produce the right updates and
deletions.

That state creates a recovery obligation. Running an input through middleware
again after a crash can produce a different answer if the previous-element state
already advanced. Durable mode therefore commits previous-element state, input
progress and transformed output together, then replays unconfirmed output without
running the middleware again.

Keep two behaviors distinct. The `map` and `jq` stages are **stateless event
mappers**: their rules see only the incoming event and ignore events that make no
sense in that context. They map `Replace` to `Replace` by default, skip a `map`
or `jq` *update* rule when the incoming update carries removals (a removal cannot
in general be mapped without prior context) with a debug diagnostic, still run
explicit `Insert`, `Replace` and `Delete` rules, and leave `Future` changes
unmapped so scheduling passes through. Malformed changes and configured
processing failures still error. `relabel`, `decoder`, `parse_json` and
`promote` forward removals and replacements, and `unwind` is the stage that uses
retained previous elements. Do not add retained state to `map` or `jq`.

The separate `drasi.continuous-model/view` factory reconstructs complete input images
and applies its declared stateless middleware, the pipeline it shares with the
`drasi.continuous-model/middleware` continuous model, once to each affected final input. It
keeps its output associations, so filtering, removed children and key changes
retract the previously emitted images without rerunning historical mapping.
A rejected envelope leaves its state unchanged.

For example, a `map` rule emits an event when `quantity < 5`. It can emit an
update at quantity 3 and ignore a later event at quantity 8. Ignoring that event
does **not** emit a deletion of the earlier output. A continuous query
maintaining `WHERE quantity < 5` can retract the result because it owns the
indexed prior state, and the view component can do the same for its configured
projection. The view runs on the same stateful continuous model runtime as the
query: with a persistent processing provider its state and output survive
restart, and it bootstraps, follows, replays and rebuilds like any stateful
continuous model. It does not participate in transactions. Without `bootstrap`,
seed it with full inputs before sending patches. Do not add hidden view
storage to `map` or `jq` to imitate it.

Read [`middleware.rs`](../src/graph/continuous_models/middleware.rs) with
[`middleware_recovery.rs`](../src/graph/continuous_models/middleware_recovery.rs). The
[middleware recovery tests](../tests/transactions/middleware_recovery.rs)
exercise storage faults as well as output shape.

### Linear transactions are one component, not a graph inside a transaction

A linear `TransactionModel` calls opted-in transactional steps directly,
without intermediate pipes or independently scheduled child nodes. Each step
receives an isolated view of state through a borrowed `TransactionContext`, and
only the container commits. Filtering is an empty change set; expansion is
several operations in the one returned batch.

For example, a normalize step and a stateful expansion step either both commit
their state and output or neither does. Connecting two ordinary stateful
continuous models with a durable pipe gives two recoverable commits, not that atomic
boundary.

Participants cannot keep mutable business state in fields on `self`, start
workers, perform external effects or commit independently. A step error can roll
back indexed state; it cannot roll back an HTTP request that was already sent. An
ordinary continuous model does not become a safe participant through a configuration
flag. Steps are not graph nodes, so their telemetry is attributed to the owning
transaction.

[`transaction.rs`](../src/graph/continuous_models/transaction.rs)
contains the linear container;
[`component/transaction.rs`](../src/graph/component/transaction.rs) scopes step
state. The [transaction model tests](../tests/transactions/transaction_model.rs)
cover rollback, output replay and interrupted replacement.

## Recovery is a chain of completion boundaries

Recovery in a general graph means following **each owner** along a path.
Persistence of one owner does not establish another owner's completion or replay
contract.

| State or progress | What it proves |
|---|---|
| Source WAL or journal and source position | Source-defined accepted or replayable history, subject to its retention contract |
| Query indexes and committed input checkpoint | This query processed that logical input; the answer may be unchanged |
| Query live-result state and output sequence | The current rows and the logical result batches produced |
| Query outbox and pending delivery | Committed output available for replay or handoff without evaluating again |
| Pipe journal and subscriber cursor | That channel's retained acceptance and handling obligations |
| Graph-owned handled-input progress | Successful local processing, forwarding, continuations and completion hooks |
| Subscriber checkpoint or `DeliveryRunner` ledger | That subscriber's explicitly recorded result or operation completion |

These positions advance at different rates and have different identities. There
is no universal cross-query completion counter. To prove completion for a test or
an operation, first establish a finite input boundary, then inspect the query and
each required subscriber owner at its own boundary.

### A storage provider must prove a usable transaction boundary

An `IndexBundle` contains the evaluator indexes and optional
checkpoint, output-history and live-result writers. The provider states which
resources take part in its session transaction. Putting unrelated writers behind
similarly named resources does not make their updates atomic.

[`core/src/graph/indexes.rs`](../../core/src/graph/indexes.rs)
validates participation and constructs the atomic-result capability.
[`operation.rs`](../../core/src/graph/operation.rs) owns serialized
transactions, rollback and fencing. Backends remain responsible for honoring
their participation and storage-survival declarations.

An interrupted operation, or a failed commit acknowledgement, may have changed
storage even though the caller did not see success. **Fencing** means rejecting
further work on that owner until cleanup or reconstruction resolves the
uncertainty. It is safer than treating every error as a confirmed rollback, and
it is why stateful components need cancellation guards, not just an
`if result.is_err()` branch after an awaited operation.

Default inline-memory queries avoid persistent machinery by using direct memory
indexes and a no-op session controller. Source-facing memory queries also have
volatile checkpoints for coordination; the minimal processing-only Core memory
provider does not get that capability automatically. Persistent queries require
persistent checkpoints, an outbox and live results, with shared transaction
participation for atomic publication. The interfaces alone are not enough.

Explicit non-atomic publication cannot satisfy an atomic-output claim. Its
persistent output path marks pending publication and refuses unfinished state on
recovery rather than presenting a stale answer as current. Reset and
deprovisioning propagate unsupported-cleanup errors; stored output carries its
producer identity, and reset markers carry their generation. Keep these
distinctions when extending [`pipeline.rs`](../src/graph/query/pipeline.rs).

### Queue acceptance, processing and effects are separate

For one durable producer, the important crash points are:

| Interruption point | Owner that must keep enough information |
|---|---|
| Before processing commits | The upstream source or journal must replay unacknowledged input |
| After processing commits, before output acceptance | The producer's saved output must replay without recomputation |
| After one output branch accepts, before all are confirmed | The producer keeps the batch; accepted branches need replay deduplication if duplicates are unacceptable |
| After an external effect, before subscriber progress commits | Destination-side idempotency or a destination transaction must prevent repeating the effect |

`delivery_completed` is the graph's all-branches-accepted callback. It does not
mean that every reaction finished its business work. A component that clears
persistent pending output there must require a durable acceptance boundary on its
outputs, or a way for its subscribers to read it again: a query's downstream
input is an in-memory ranked queue, so a
[chained persistent query](#chained-persistent-queries)
resumes by asking its upstream to replay retained output.

Likewise, a reaction's completion declaration (`ReactionCompletion::Accepted` or
`Handled`) describes what its successful handler proves. A retained pipe cannot
upgrade an acceptance-only plugin to completed handling. The
[recovery-contract tests](../tests/recovery/recovery_contracts.rs) exercise
those mismatches.

<a id="producer-port-views"></a>

### Producer port views

A producer that needs its subscribers' progress, to resume, to confirm its
upstream history or to number its changes, binds its own port view
(`QuerySourceProgress::port_view`): a source through `source_progress` (the
Host creates it for any factory that declares that service), any producer
through `ComponentRecovery::with_port_progress`. A view whose owner is not the
producer itself is refused. The graph keeps the view
([`engine/port_progress.rs`](../src/graph/engine/port_progress.rs)):

- **Subscribers** are found from the producer's edges, through stateless
  relays, at each component that saves input progress (committed or
  volatile). A durable pipe (QoS, retained) counts as one subscriber at the
  last change it stored; its own subscribers read on from their own
  positions. Installing, unbinding, starting, stopping and failing an edge's
  subscriber refresh the set, and `subscriber_progress` returns each one's
  actual owner.
- **States.** A subscriber is `Recovering` while it runs without recovered
  progress, `Active` once ready, and `Excluded` while the graph has announced
  it stopped or failed (its edges are switched off; see
  [Volatile edges switch with their subscriber](#volatile-edges-switch-with-their-subscriber)).
  A stopped subscriber does not hold the producer's history.
- **Confirmation** is the oldest saved position of the active subscribers and
  durable pipes, by the producer's ordering rule or, without one, by its own
  numbering, per key (the rule's key, or the producer's and each output
  stream's). It does not move while a subscriber is recovering, and moves
  backward only for a re-read pin (see [Catch-up requests](#catch-up-requests)).
- **No subscriber running.** Once the view has settled and every subscriber is
  `Excluded`, or there is none, the view says that nobody holds the
  producer's history (`SourceProgressSnapshot::history_unheld`). A durable
  pipe always holds. The producer then keeps history beyond the confirmed
  position only up to its own configured limit, releases the oldest beyond
  it and records the loss, so a subscriber that returns behind it takes a new
  snapshot or fails. Writes to the producer never fail because of retained
  history.
  The limit is each source's own:
  PostgreSQL [`stoppedHistoryLimitBytes`](../../components/sources/postgres/CONFIGURATION.md)
  (WAL behind the server's WAL end, 1 GiB by default),
  SQLite [`stoppedHistoryLimitBytes`](../../components/sources/sqlite/CONFIGURATION.md)
  (journal bytes, by default up to `maxJournalBytes`; a full journal retires
  its oldest transactions), MySQL the server's binlog expiry
  ([`binlog_expire_logs_seconds`](../../components/sources/mysql/CONFIGURATION.md))
  and SQL Server its
  [CDC cleanup retention](../../components/sources/mssql/CONFIGURATION.md).
- **Reservation.** For each output stream the view keeps a floor at least as
  high as every number any subscriber reported. Before an emission numbered above
  it is sent, `forward_emissions` moves the floor `2^20` above it and saves
  it. The floor is published in `transport_sequences` and, unless subscribers
  may save the producer's positions under the stream's key, as
  `checkpoints[Stream]`; producers start their numbering above it.
  `forward_emissions` also refuses a new position (after the last one sent,
  by the rule) numbered at or below the last one.
- **Persist, then publish.** Every change is saved (one `ComponentState`
  commit in the `port-progress.<graph>` scope of the bound state store)
  before the view publishes it, so a crash never leaves the store behind what
  the producer confirmed upstream. A stored view is ready as soon as it is
  loaded at the producer's Start, so after a crash the producer starts at
  once. A view without a store has nothing recorded in a new process; it is
  ready once each subscriber has recovered or stopped, then for the life of
  the process. `reset_generation` stays 0: a subscriber's reset does not
  change it.
- **Recovery assertions** count each subscriber on the producer's paths that
  saves its progress atomically as covered. A subscriber reached on several
  paths is covered when each path keeps its own entry: at most one direct
  path, and every other path through stateless relays with its own streams.
  This holds with or without an ordering rule (see
  [A producer declares how its positions compare](#a-producer-declares-how-its-positions-compare)).
  Paths that cannot be told apart are reported as `AmbiguousReplayPath`.
- **Cleanup** keeps every subscriber's progress owner until the producer's
  cleanup completes.

<a id="a-producer-declares-how-its-positions-compare"></a>

### A producer declares how its positions compare

A producer's progress is its own port view (see
[Producer port views](#producer-port-views)), never a subscriber's.
`ComponentRecovery::with_subscriber_positions` keeps the producer's source-defined
`InputPositionPolicy`. Source positions may describe a WAL commit, a row within
a commit, a binlog boundary or a journal epoch. Every input and checkpoint pair
must be comparable in that source's domain. Invalid or incomparable positions
fail; they never fall back to comparing query sequences numerically.

[`engine/position_binding.rs`](../src/graph/engine/position_binding.rs)
binds a producer's policy into each subscriber's input progress when an edge
is installed. From the installed edge it walks upstream through stateless relays
to every producer that originates progress, and downstream through stateless
relays to every subscriber that owns handled input progress (committed or
volatile). A stateless relay is a continuous model with `ProcessingRecovery`
`Stateless` and relayed output progress that owns no input progress. A
subscriber added after its producer started is bound the same way. A
component's Start binds its input and output edges again, so a replacement
instance is bound too, and the same producer and policy may bind again on a
new path. Each path is bound on its own: the subscriber keeps the policy's key
for the producer's direct edge and one `SourceProgressKey::Path { producer,
streams }` entry (stored as `CheckpointKey::Path`) for each path through
stateless relays, holding the producer's positions. A subscriber reached
directly and through a relay therefore sees each change once on each path,
and the two paths advance at their own rates. The relay's output edge is
routed by the producer's rule (`position_binding::relay_route`), so it switches,
filters repeats and records skips by the producer's positions, found through
the changes' lineage. The producer's port view takes the oldest of a
subscriber's entries, and holds a relay path that has saved nothing yet where
the view stood when the path appeared.

A producer without a policy keeps its direct edges as they are: each is keyed
by the producer's own numbered stream (or source). Its paths through stateless
relays are bound too, and each keeps its own `Path` entry ordered by the
producer's own output numbering: its declared logical progress, its own
source sequence when the change's source metadata names the producer, or else
its emission sequence on its output stream. Source metadata that names
another component is provenance the producer inherited, never its numbering.
The subscriber records which of the producer's keys each path is numbered
like (`QuerySourceProgress::relayed_paths`; a bootstrap handover through
`relayed_keys` records it too), and the view folds the path's entry into that
key; until then it holds the path where the view stood when it appeared. Edges
from a producer without a policy do not filter repeats; the subscriber's input
progress drops them per path. A relayed change without lineage keeps its
immediate numbering.

A path entry holds the producer's place for the first change a relay derives
from one input. When a relay derives several changes from one input on one
port, the graph marks the second and later ones with the `graph/relay-fanout`
annotation (its value is the relay's output stream). They share their input's
position and numbering, so they are numbered by the relay instead: the
subscriber keys them by their immediate stream and a routed edge does not
filter them. Capture contracts at construction, activation and supported
reconfiguration, never per envelope.

<a id="volatile-edges-switch-with-their-subscriber"></a>

### Volatile edges switch with their subscriber

[`engine/edge_delivery.rs`](../src/graph/engine/edge_delivery.rs) gives
every Bounded, ByteBounded, Broadcast and Ranked edge a switch and a repeat
filter. Durable pipes (QoS, Retained) and opaque External pipes keep their own
read positions and are neither switched nor filtered.

- The graph switches a subscriber's edges off when it publishes "not ready" at a
  stop request or stop completion, and "unavailable" at a failure. A send that a
  stopped subscriber's full pipe is blocking is abandoned at that moment, so a
  stopped or failed subscriber never holds back its producer or siblings. A
  component's own readiness never switches an edge: that stays backpressure.
- The edges switch on when that subscriber's Start begins, before its
  bootstrap window captures. An edge installed while its subscriber is off is
  installed off.
- With the producer's ordering rule, a switched-on edge drops every change at or
  before the last position it delivered, so a re-emitted range reaches no
  subscriber twice, including subscribers without input progress. Positions the
  rule cannot order restart the edge's history; the subscriber's own input
  progress still checks them.
- The first positioned change an edge delivers after it was switched back on
  with changes skipped carries an event-local `subscription/start` control
  whose payload is the last skipped position, unless the producer re-read from
  the first skipped change. The receiving node removes it before the subscriber
  sees the change. When the subscriber's saved position is before that payload,
  the node fails with `QueryRecoveryError::SourceResetRequired`. A subscriber
  without saved progress ignores it. Producers cannot emit this control kind.

A stateless relay keeps no progress, so it passes a marker it receives on to
the next change on each of its output edges; its subscribers check it against
their entry for that path. When only the relay was stopped and its producer
re-reads, the relay's restart pins the producer for its subscribers instead
(see [Catch-up requests](#catch-up-requests)).

<a id="catch-up-requests"></a>

### Catch-up requests

A returning persistent subscriber whose producer passed its saved position
catches up without changing what any other subscriber receives.

- **The request.** `PipeBootstrapProvider` resumes each relayed bootstrap edge
  with a `BootstrapRequest` carrying `catch_up_after` (`SourceCatchUp`: the
  source and the subscriber's committed checkpoint for it). It is exclusive
  with `resume` and `replay_after` and requires a persistent subscriber.
- **From history.** The source's `BootstrapRelay` forwards the request to its
  paired provider. A provider whose `catches_up()` is true is prepared
  (`ResetRequired` means the position is gone) and answers through
  `open_catch_up`: the source's own changes after the position, sent as
  `bootstrap/output-replay` records and checked in the source's order by the
  subscriber, then `Complete` with the handover watermark. They become the
  subscriber's prepared input replay, evaluated before its live pipes; its
  input progress drops live repeats. A source declares this in its
  coordination offer (`BootstrapCoordination::catch_up`); plugin coordinators
  answer through `PluginSourceBootstrapCoordinator::open_catch_up`.
- **By re-read.** A provider that cannot answer fails the session typed
  `CatchUpFailure::Unsupported`. A source that declares
  `ComponentDescription::rereads` then answers itself through its relay's
  re-read check (`BootstrapRelay::bind_reread`, asynchronous): the position is
  retained, or `PositionUnavailable`. A plugin source answers through
  `PluginSource::reread_check` (capability `reread_check`, operation
  `REREAD_CHECK`), which the Host binds to its relay. At the subscriber's
  Start, each switched-on edge that skipped changes of such a producer (and,
  for a direct edge, has no catch-up-capable provider) waits for the re-read:
  it skips the producer's new changes until a position it already skipped
  arrives. The edge's subscriber pins the producer's port view; once it has
  recovered, the view's confirmed position moves back to the older of its
  saved entries and the edges' last deliveries (the only backward move) and
  `reread_generation` increases. The producer re-reads from there, every edge
  drops what it already delivered, and the pin is released when the waiting
  edges received the re-read or the subscriber stops. Several pins take the
  oldest position. A relay path is always caught up this way: its changes are
  the relay's, not the provider's.
- **History gone.** `PositionUnavailable` makes preparation return
  `ResetRequired`, so only that subscriber resets (AutoReset) or fails
  (Strict). A re-read that cannot go back far enough reaches the waiting edge
  after its first skipped position, and the start marker fails the subscriber.
- **Replacement.** A recreated subscriber starts with the edges of the one it
  replaced, so it catches up from the replaced instance's saved position the
  same way.
- **At bind.** A subscriber that commits its input progress is refused on its
  direct data edge (`Incompatibility::CatchUpUnavailable`, a terminal Binding
  failure on that subscriber) when its producer has a port view and the
  subscriber can use neither way: the producer declares neither `rereads` nor
  `BootstrapCoordination::catch_up`, or it declares catch-up from history only
  and the subscriber's bootstrap lane does not reach a provider paired through
  that offer. The lane follows `StateLane::resolve`: a subscriber with a seed
  of its own (`local_seed`, or a bootstrap provider on its own bootstrap
  input) or one that declines initial state on the edge has none. A producer
  that re-reads accepts every subscriber. A subscriber whose description
  declares volatile progress takes a new snapshot when it returns, so it is
  never refused.

Replay and retention use each owner's physical coverage, including independently
captured snapshots. Emission floors separately include the relevant logical and
transport counters and retained allocations. Taking the minimum or maximum of all
counters as one cursor is wrong. Queries, durable middleware and transaction
continuous models filter physically covered input per owner while keeping truthful
transport progress.

A position policy is not one source per query, a shared query transaction, or
an acknowledgement inferred from queue acceptance. Source-specific history
retention is an additional contract; the policy alone neither retains WAL nor
makes volatile owners durable.

### The graph can own volatile handled-input progress

[`engine/input_progress.rs`](../src/graph/engine/input_progress.rs) owns
the optional `ComponentRecovery::with_volatile_input_progress` publication for
standalone continuous models and ordinary Handled reactions. It is a separate field from
atomic `committed_progress`, so incompatible owner claims are rejected rather
than overwritten. Accepted reactions, sources, services, atomic participants and
delivery wrappers are not eligible. A factory's ability to create transactional
steps does not exclude its separately constructed standalone continuous model.

Publish only after handler success, all output acceptances, continuations and
completion hooks. Batched preflight computes prospective duplicate decisions
without publishing; only completed handling confirms them. Covered replay may
advance transport progress without replacing the handled cursor. Failure or
cancellation fences the owner, and restart requires successful cleanup; an
unclean drop does not release writer ownership.

A clean stop and start of the same instance keeps the volatile handled prefix; a
replacement writer advances the generation and clears it. This is not persistent
replay or an external-effect transaction. Keep the large optional tracking state
boxed and off the default path. The
[normal, batched and interrupted-input tests](../tests/recovery/input_progress.rs)
protect these boundaries.

### Retained and multicast pipes make obligations explicit

A bounded FIFO releases capacity on receipt. A lossless retained journal must
keep data until handling is acknowledged. QoS multicast extends that to one
append with independent subscriber cursors: the slowest required subscriber can
keep old data retained.

Temporary disconnection is not subscriber retirement; otherwise a slow subscriber
that reconnects would silently lose its backlog. Only `retire` releases a
subscriber's obligation; the graph calls it when the edge is removed
(unsubscribing), unless the subscriber's component is removed with its data
preserved. Subscribing the same edge again later is a fresh start from its
new `SubscriptionStart`, never the retired position. Lossy retention and gap skipping are explicit
policies, and skip diagnostics must follow confirmed cursor advancement, not a
cancelled attempt to advance it.

Subscribers come from edges, not from the channel definition. Each
`QosPipeConfig` carries its subscriber and `SubscriptionStart`; before
`construct_pipe` binds an edge it awaits `PipeProvider::subscribe`, which
creates a missing cursor from that start under the channel's state lock and
persists it, so the cut is exact against concurrent appends. An existing
cursor is never moved; a retired one is replaced by a fresh cursor. Because the
definition and the resource recipe do not list subscribers, adding one
rebinds only its own new edge: no sibling rebinds, no admission or replay
resource is replaced, and the producer is paused at most, never restarted.
The subscription tests in [`engine/tests.rs`](../src/graph/engine/tests.rs)
prove this, and the erasing removal, on a running producer.

For example, alerts has handled output 42 but audit is still at 39. A lossless
shared journal may have to keep 40 to 42 for audit and eventually block new
publication. Restarting audit resumes its cursor; removing its socket or read
handle does not authorize pruning that backlog. This differs from an expiring
dashboard follow lease, which can fail and rebuild from a snapshot.

Read [`retained.rs`](../src/graph/pipe/retained.rs) and
[`retained_store.rs`](../src/graph/pipe/retained_store.rs) for a single
subscriber, and [`qos.rs`](../src/graph/pipe/qos.rs) for multicast.
[`journal_budget.rs`](../src/graph/pipe/journal_budget.rs) handles optional
full-envelope byte accounting. Persistent page limits bound the payload cache,
not total startup validation: the owner still checks all retained history.

With page limits, a journal's in-memory entries hold only the cached page.
Retention and capacity decisions must therefore come from the journal's metadata
(the oldest retained position and the retained count), never from the cached
entries; otherwise an append can trim records that a subscriber has not
acknowledged. `retain_from` in [`qos.rs`](../src/graph/pipe/qos.rs)
is the single place that plans this, for both private and shared journals.

Byte quotas are not a bound on process memory. Metadata, in-flight envelopes,
component state and backend buffers are additional costs. Some pipe budgets
admit a lone oversized event; the source-time merger does not. Check the specific
owner's admission rule rather than generalizing from another queue. Capacity and
backpressure are not an events-per-second rate limit either.

### Admission receipts and output replay receipts solve different retries

Source admission records a client session, a consecutive client sequence and the
content with the journal append. A retry returns the same bounded receipt instead
of appending again. `SourceAdmission` delegates through the graph's mailbox to
the outgoing channel, not to a source-private worker or queue. Call `wait_active`
after startup to fence the mailbox binding; lifecycle `Running` is not that
fence. Activation waits are event-driven, cancellation-safe and cannot succeed on
a superseding processing generation.

Client admission requires a persistent QoS channel with backpressure
retention: a journal that could drop an accepted write (`pruneOldest`) is
refused, so a full journal refuses a submission instead of losing an earlier
one. `admit` fails fast when the journal is full (the SDK reports
`CapacityExhausted`).
`admit_wait` instead waits for mailbox space, the journal lock and subscriber
capacity without another queue, worker or timer; it never crosses an
activation generation or retries an uncertain write. A network source that is
still refused at its request deadline answers a session-protocol submission
with HTTP 429 (`CapacityExhausted`, `Retry-After: 1`) or gRPC
`RESOURCE_EXHAUSTED`, without consuming the event's sequence, so the client
retries it. `admit_message` and `admit_message_wait` take an
`EnvelopeMessage`, which carries the input's execution context with it; session,
sequence and receipt semantics are the same. A dropped response does not prove
non-acceptance: resolve the outcome against the saved receipt, and reconstruct
first if the channel is fenced. Callbacks inside an opted-in graph use
`SourceAdmission::feedback` (see
[Feedback shutdown](#feedback-shutdown-drains-same-graph-callbacks)).

Output replay tracking instead recognizes an existing persistent producer's
logical output. It must not assign a fresh source identity to a replayed query
result. Receipt windows are bounded; an expired or content-conflicting identity
fails explicitly rather than becoming new input.

The two services live in
[`qos/admission.rs`](../src/graph/pipe/qos/admission.rs),
[`qos/ingress.rs`](../src/graph/pipe/qos/ingress.rs) and
[`qos/replay.rs`](../src/graph/pipe/qos/replay.rs). They are
alternative channel modes. Use the
[QoS integration tests](../../lib-integration-tests/tests/qos/main.rs)
for persistent receipt and membership behavior.

Tracked producers also persist destination membership. While output is pending,
silently changing a port, subscriber or journal would erase an obligation.
[`bindings.rs`](../src/graph/output/bindings.rs) pins those
identities. Replacing a subscriber's configuration under the same destination
identity neither creates a new obligation nor erases the old one.

### Shared storage removes one commit gap, not every gap

`SharedStorageGroup` places one processing owner and its participating QoS
journals in one proven storage transaction. The producer reserves journal
capacity before entering the transaction, then commits state, input progress,
saved output and journal appends together.

Waiting for capacity must not hold the transaction gate, because subscribers may
need that gate to acknowledge and release capacity. Once processing begins, the
lock order is **group transaction gate, then channel state**, including paged
reads and refills. Reversing it introduces a deadlock that ordinary functional
tests may miss.

An uncertain shared transaction fences the group and wakes blocked users with
errors. Healthy producer quiescence is different: subscribers may still drain.
The group is not a transaction across arbitrary queries, providers or remote
systems; separately stored branches keep their own handoff gap.

Read [`shared_storage.rs`](../src/graph/pipe/shared_storage.rs),
[`qos/shared.rs`](../src/graph/pipe/qos/shared.rs) and
[`core/src/graph/transaction_group.rs`](../../core/src/graph/transaction_group.rs).
The [journal-budget tests](../tests/pipes/journal_budgets.rs) include
shared paging and recovery. The time merger requires a standalone transaction
owner rather than joining this group.

### Subscriber completion closes a different boundary

`DeliveryRunner` remembers exact input identity and content and the completed
prefix of operations. If a batch contains A, B and C and B fails, C must not run
and the upstream batch must not be acknowledged. On retry, already confirmed
operations stay confirmed.

For external handlers, an effect can succeed before its progress commits; the
stable operation ID lets the destination deduplicate. Transactional handlers
instead commit local business state and one operation's completion together
through the borrowed transaction context. Neither mode implies whole-batch remote
atomicity.

The implementation is [`delivery.rs`](../src/graph/delivery.rs), with
ownership protection in
[`delivery/retirement.rs`](../src/graph/delivery/retirement.rs). It
shares output identity rules with journal replay. Do not put this ledger on
ordinary fast reactions that did not request it.

Finally, `assess` in [`engine/recovery.rs`](../src/graph/engine/recovery.rs)
walks the contributing paths to a requested subscriber and checks their contracts,
transport policy, progress ownership and storage survival. It validates a
requested guarantee; it does not activate missing recovery services. A durable
index alone cannot repair a source that cannot replay.

## Resource ownership and cancellation-safe cleanup

### Resource dependencies set construction and cleanup order

Data edges describe event flow. Resource dependencies describe which owners must
stay alive for other owners to work. They are related, but they are not the same
graph.

For a journal that uses a shared storage group, the storage must be created first
and stay alive until the journal and its users are cleaned up. Declare that
dependency so the controller can enforce the order; a host-side cache holding a
matching path is not a substitute.

[`engine/resources.rs`](../src/graph/engine/resources.rs) calculates
construction order and reverse cleanup order, validates ownership combinations
and includes transitive dependents in changes. Borrowed resources keep their
external owner; they cannot keep a graph-owned prerequisite alive when the
external owner does not control its lifetime.

### Cancellation must not lose cleanup

Cancellation is the difficult case. Dropping a future does not undo a socket
bind, a blocking write, a nested task or an external effect. Owners must keep
enough state to finish cleanup and to prevent overlapping reuse.

In particular, do not remove a worker's join handle from its owner before an
await that can be cancelled. If the caller disappears at that await, there must
still be an owned handle to join on retry. Use
[`workers.rs`](../src/workers.rs): ownership is acquired before
the spawn, and handles are removed only after their completion is observed. An
abort request is not a completed join. Some I/O and draining workers must not be
aborted on timeout at all (`join_owned_worker_gracefully` keeps them).
Plugins use the same helpers from `drasi_contracts::workers`.

The same principle applies to graph instance leases, node-task registries,
storage I/O scopes and controller cleanup. A failed cleanup leaves an owned,
retryable obligation, not permission to open a replacement against the same
resources. Dropping a `GraphRun` can mark cleanup as required; only an awaited
asynchronous cleanup can finish it.

### Graceful stop and forced cancellation

Graceful graph or component stop first quiesces the selected producers, upstream
to downstream, and drains the selected edges. Once an input is admitted to a
continuous model or reaction, its call, continuations, forwarding and required
acknowledgement finish before stop hooks run. Graph-owned source admission
likewise finishes a submitted journal or registration transaction; quiescence
cancels only the wait for another request, then rejects queued requests without
claiming that they were accepted. Pending activations stay in their original
start report until the stop explicitly supersedes them.

A graceful timeout is an explicit failure, not a forced abort or a successful
stop. The in-flight operation stays owned. Eligible paused members are resumed,
every resume failure keeps its component identity, and a later stop can retry
after the work completes. `GraphControl::force_cancel_components` is the explicit
escalation for a selected domain. It requires every registered user of the
shared resource domain and the required propagation boundaries; unfinished
resource construction or cleanup, or deferred resource metadata, rejects the
request before any cancellation. `ForceCancellationReport` separates interrupted
work from the cleanup joined afterwards. Completed cleanup is not rollback, and an
interrupted generation needs explicit reconstruction with a changed specification
rather than reuse through stop and start.

Cleanup ordering uses the captured **progress-owner dependencies**, not every
data edge or all same-named resources. Stop the producer before retiring the
query and subscriber owners it reads. A failed or timed-out producer stop keeps
those owners and its original typed cause, while unrelated hooks can still run
under a small cleanup budget. Do not launch all stop hooks concurrently, and do
not serialize unrelated cleanup behind one failed branch.

At the boundary, `PluginComponentProxy` keeps an accepted STOP operation
across cancelled and timed-out waits and fences new component and control work.
A retry polls that operation rather than starting another stop. Its reader
bindings stay active while accepted SQL or HTTP work drains, and retire only
after confirmed successful cleanup. A CLOSED capability or a malformed nonempty
unit reply is an error, not proof of drain. Bootstrap coordinator cleanup follows
the same rule for its separate readers.

`GraphControl::cancel()` and dropping a run force the whole graph: they can
interrupt writes, fence owners and require reconstruction. Idle `next`, receive
and service waits still have their cancellation contract, and unfinished
construction or start may be cancelled. No graceful deadline can preempt a plugin
that blocks the executor thread.

Use the [graceful-stop tests](../tests/lifecycle/graceful_stop.rs) for blocked
handlers, durable continuations and deadline and retry behavior. Admission
tests also compare graceful drain with forced cancellation on both sides of the
journal commit. Use the [runtime lifecycle tests](../tests/lifecycle/runtime_lifecycle.rs),
[resource dependency tests](../tests/reconciliation/resource_dependencies.rs) and
[`core/src/graph/io_scope.rs`](../../core/src/graph/io_scope.rs)
when changing ownership. Test cancellation *during* cleanup, not only before
cleanup starts.

### Stopping and shutting down an instance

`DrasiLib::stop()` and `DrasiLib::shutdown()` differ in purpose:

| Operation | Result | Notes |
|---|---|---|
| `stop()` | Components stopped; the instance can start again | A sweep, not a transaction: it interrupts startup, stops subscribers before producers, attempts every component even when one fails and reports all failures together. An incomplete stop is remembered, so calling `stop()` again retries the remaining components instead of reporting "already stopped". A record that a concurrent configuration change replaced or removed is skipped, because that change owns its lifecycle. |
| `shutdown()` | Permanent teardown | Stops components, joins graph-owned tasks, cleans up instance adapters, confirms that cleanup completed and closes the configuration store. It releases persistent index handles without deleting data, so another `DrasiLib` in the same process can reopen, for example, the same RocksDB path. Calling it again retries unfinished cleanup. |
| `shutdown_with_outcome()` | The same teardown, returning `ShutdownOutcome { completion, result }` | `ShutdownCompletion::Complete` means every owned cleanup finished, including worker joins, the configuration store's close acknowledgement and the management driver join; it does not mean success, because a driver can fail after its cleanup completed. Unknown or interrupted cleanup is `Incomplete`. Completed phases are not torn down again on a retry. |

Both waits are bounded by `with_shutdown_timeout_ms` (60 seconds by default),
and each owner's cleanup by `with_cleanup_timeout_ms` (5 seconds by default). A
timeout does not abandon unfinished work: the shutdown driver owns its accepted
drain independently of the caller's deadline. The configuration store is closed
only after processing owners are gone, or when every failure is terminal and
retrying cannot change it (`shutdown_failure_is_terminal`). See `stop_all` in
[`graph/runtime.rs`](../src/graph/runtime.rs) and `shutdown_inner` in
[`lib_core.rs`](../src/lib_core.rs).

Terminal instance shutdown keeps the graceful boundary before the final driver
cancellation once deployment is complete. Cancelling query processing first could
fence a progress owner while an upstream database worker still needs it. An
interrupted deployment keeps its cancellation path and all of its startup and
cleanup causes; it is not reported as a successful graceful shutdown.

### Feedback shutdown drains same-graph callbacks

Some applications admit new input from inside a processing callback, such as a
reaction that feeds a source in the same graph. A plain stop would fence that
admission while the callback still needs it. `with_feedback_shutdown(true)` on
the builder (`GraphBuilder::feedback_shutdown(true)` for a direct
graph) opts into a finite drain before whole-graph stop:

1. External admission is fenced first; wakeups that were not yet admitted stay
   pending.
2. Same-graph callbacks keep admitting through `SourceAdmission::feedback()`,
   which returns a `FeedbackAdmission` usable only inside an awaited processing
   callback of the same graph. `in_feedback_context()` tells shared code which
   path it is on; it grants no authority.
3. Work is registered before polling or dequeueing and kept until its
   acknowledgement, so the drain ends at a stable activity epoch with idle
   pipes.

Deadlocked or infinite feedback fails within the cleanup budget without
acknowledging unfinished input. The drain does not make uncertain effects safe or
volatile data durable, and spawned workers and external ingress must use ordinary
admission. See [`feedback.rs`](../src/graph/pipe/feedback.rs) and
[`qos/ingress.rs`](../src/graph/pipe/qos/ingress.rs).

## Live changes and persisted desired state

### A graph definition is compiled into the desired state

A graph definition is one YAML document per instance
(`drasi_contracts::definition::GraphDefinition`, read and written by
[`definition/`](../src/definition.rs)). It declares components by role
section (`sources`, `continuousModels`, `reactions`, bootstrap providers and
services), their `kind`, `version`, `config` and inputs, the stores and
providers they bind, `defaults`, `instance` settings, parameters and
isolation groups. Environment and parameter references (`${...}`) stay
references in the stored state; secrets are always references.

| Entry point | What it does |
|---|---|
| `DrasiLibBuilder::with_definition`, `with_definition_yaml`, `with_definition_file`, `with_parameters` | Seeds the instance at `build`. With the memory store the definition always seeds it; with a durable store, only when the store holds no configuration for it, and otherwise the whole definition is ignored (`DrasiLib::seed_outcome` reports which). The builder never changes configuration that already exists. |
| `DrasiLib::apply_definition(definition, options)` | `ApplyMode::Replace` makes the definition the whole desired state: additions are created, differences are updated by each factory's plan and omissions are deleted. `ApplyMode::Merge` lists only additions and updates and removes nothing. Entries match current components by `id`, then by name. |
| `DrasiLib::preview_definition` | The change an apply would make, computed the same way and not committed |
| `DrasiLib::export_definition` | The stored state as a definition in normal form: each component by name with its `kind`, `version`, `config` and inputs, every structural field the author wrote (an authored `initialState: true` included) and each setting that differs from its default, references as written, no secret, and IDs only for exact identity or the IDs the author wrote |
| `DrasiLib::make_values_permanent` | Stores the current values of selected environment and parameter references as literals |
| `DrasiLib::create_managed_component`, `remove_component` | Partial edits: a one-entry merge of a definition's component entry, and a deletion |

All of them are requests to the configuration owner, which compiles the
definition against the current state in the driver
(`AuthoringOperation::Definition`), resolves the request's one-time
**directives** (`replace`, `restart`, `retire`) from names to IDs, refuses the
changes the specification forbids (a kind change with `id`, a changed
application component, a second update of a component whose update is
incomplete, and others) at their place in the definition, runs the
compatibility check over the whole proposed state (check point 1 in
[When the graph compares them](#when-the-graph-compares-them)) and commits
through `Driver::commit_prepared`. A merge (`definition::compile_merge`, laid
over the current state by `apply::overlay`) compiles only its entries: names
resolve to its entries, then to the current components, stores and providers,
and what it does not mention keeps its stored records. Refusals are
`DrasiError::InvalidConfig` carrying a `DefinitionError` with one issue per
problem, each at its location.

The compiled `DesiredTopology` holds declarations only. A connection whose
endpoints are both declared is in `relationships`; one that names a component
not yet declared is kept in `boundary_relationships`, and a required one binds
when its missing endpoint is declared, without changing either UUID. Both lists
are owned desired configuration, not inspection context. Business
configuration stays opaque: a UUID-looking string inside a plugin's settings is
never rewritten or treated as a reference.

### Reconciliation changes an owned topology

A preview computes the affected components, bindings and resources at a specific
revision and set of generations and epochs. Reconciliation rechecks that
evidence, quiesces or stops affected work, performs supported replacement or
rebinding, and keeps unrelated instances.

The goal is controlled change, not an all-or-nothing deployment transaction. If
cleanup fails, already-stopped components can stay stopped. If a new factory
fails, its declaration and failure stay visible. An in-place update is valid only
when the component supports it and the component contract permits it.

[`controller/reconcile.rs`](../src/graph/engine/controller/reconcile.rs) owns impact
calculation and reconciliation rules;
[`engine/controller.rs`](../src/graph/engine/controller.rs) executes the
lifecycle work. The [reconciliation tests](../tests/reconciliation/reconciliation.rs)
exercise stale previews, partial outcomes and unaffected components.

Committing the desired topology is the dividing line for errors. Counter,
slot-ownership, ordering and peer-attachment checks finish before the first live
mutation. The commit holds every required slot lease and the peer-topology lock,
then mutates without a fallible return. Plugin-backed transports, handlers and
retired objects are released only after that lock is released. One inspection
publication contains the new desired and observed revision. A rejection before
commit keeps the old topology; it does not roll back earlier draining, stop hooks
or external cleanup.

After commit, `execute` always returns the `ReconciliationReport` with
`committed` set; only cancellation returns an error. Realization,
recovery-validation, settle and startup failures are recorded in
`report.failures`. Resumption attempts every eligible paused producer, aggregates
failures and leaves unsuccessful members visibly quiesced or unavailable. If the
graph has not settled, or another lifecycle operation owns the controller,
components marked for automatic start are queued in `pending_auto_start`, and the
controller starts them once it is free. A caller must therefore read the report,
not just the `Result`, to learn whether the change was fully applied.

Disjoint start, stop and drain groups can progress concurrently, and a
conflicting stop may supersede a start. Single-component starts and stops from
`ComponentHandle` that conflict with an in-flight group are queued in
`handle_requests` rather than failed. Each component's requests begin in arrival
order, are revalidated against its current generation, and are dropped if their
caller has gone. A stop that reaches the controller rejects the same component's
queued starts with `StartSuperseded`, so a completed stop is never undone by an
older start. Conflicting group, structural and recovery-freeze commands still
return `OperationInProgress`.

### Durable acceptance precedes realization

Managed configuration persists *what the instance should contain*. Its
configuration store is separate from query indexes, event journals and subscriber
completion state. Every initialized `DrasiLib` has a configuration store; the
default is a private in-memory store.

```mermaid
flowchart LR
    R[Request plus expected revision and ID] --> V[Validate and protect affected recovery owners]
    V --> C[Commit desired definition and receipt]
    C --> A[Return durable acceptance]
    C --> E[Reconcile resources and components]
    E --> OK[Target realized]
    E --> F[Accepted target with visible failures]
    F -->|fix dependency and retry| E
```

A listener port may be unavailable after the definition is accepted. That is a
realization failure, not evidence that acceptance was rolled back. The client
resolves the same request ID, and the runtime retries the retained target instead
of pretending the configuration is empty.

The management driver in [`management/runtime.rs`](../src/management/runtime.rs)
serializes these requests and owns acceptance and reconciliation.
[`management/store.rs`](../src/management/store.rs) defines the external store
contract. Resource resolution uses supplied resolvers and recipes; the library
does not become a plugin loader or depend on a particular encrypted store.

Persistently managed members reject configuration writes outside that path.
Unmanaged objects and externally supplied resources are neither silently absorbed
nor removed. A configuration snapshot records reconstructible definitions, not
processing state; restoring it cannot rewind a database, restore pruned events or
undo an external effect.

`create_component` accepts one factory definition and returns a declaration
handle once it is declared, keeping a failed construction for retry. A
declaration may precede its factory; registering the factory wakes normal
reconciliation rather than a polling worker. Recipe batches with UUID
allocation use `create_managed_components`, process-local deferred batches
use `create_components`, and single additions are one-element batches through
the same acceptance path.

`GraphConfigurationSnapshot::reconstructible_topology()` exports explicit
factory, resource and pipe recipes with implementation and configuration
versions and the original secret references. Opaque external bindings are
refused rather than replaced by invented empty settings. The Host's versioned
index-provider registration can satisfy pinned recipes; an unversioned
registration cannot. Server defers resource construction to the graph so missing
dependencies remain owned declarations. Durable source-time merger recipes
require an independent persistent atomic provider; shared groups and volatile
memory are not interchangeable profiles.

### The configuration change and its journal

Every accepted request produces one **configuration change**
([`management/change.rs`](../src/management/change.rs); types in
`drasi_contracts::configuration_change`). A desired state is split into
keyed records: the `instance` settings, the `graph` (its ID, `defaults`,
parameter declarations and pipe requirements), one record per resource ID,
one per component ID and one per connection (`ConnectionKey`: the subscriber
and its input port, the producer and its output port). Every stored fact belongs to
exactly one record, so applying `diff(a, b)` to `a` gives `b`. Stored facts
name components by ID, never by name, so a rename with `id` changes only that
component's record. A new stored field needs a home in a record; the change
tests in `management/change/tests` fail otherwise. Both states are resolved
with one run's values before they are diffed (`diff_in_run`), so a value that
changed only because the environment did is not a difference.

`Driver::commit_prepared` is the one place an accepted request's change is
computed (`journal::configuration_change`), with the accepted update plans and
the request's directives; seeding computes it the same way. The store's
`commit` writes it as an immutable **journal** entry atomically with the new
state and the receipt. A request that changes nothing and carries no
directive keeps its revision and writes no entry. A planned update is the
change's `updated` component operation and stays incomplete until
`ConfigurationSession::complete_updates` marks it; a `replace` or `restart`
directive, and the erasure of each component the entry deletes, are the
entry's accepted directives, executed after the commit
(`Driver::finish_directives`) and confirmed the same way. Stores keep no
separate pending list: `CommittedConfiguration::pending_updates` and
`pending_directives` are derived from the journal and its completion marks.

The `drasi.source/configuration-changes` source
([`management/change_source.rs`](../src/management/change_source.rs))
publishes each journaled change as one change set
(`ConfigurationChange::to_change_set`) numbered by its revision. It reads the
journal through its `configurationJournal` resource when the driver adopts a
committed revision and keeps no copy of the configuration: its starting state
is the committed configuration's records and its replay is the journal, so a
subscriber misses and repeats nothing.

**Configuration stores.** Every initialized instance has one; the default is
a private memory store ([`management/memory.rs`](../src/management/memory.rs)),
and [`drasi-config-store-redb`](../../components/config_stores/redb/src/lib.rs)
is the persistent one. A store declares what it provides through
`ConfigurationStore::capabilities()`: a persistent store provides
`configurationPersistence` (and so `stableComponentIds`) and requires
`reconstructible` of every component; the memory store claims nothing.
Implementations must protect credential-bearing records, journals, receipts
and snapshots included, at rest.

### Live updates: assess, then apply at a boundary

Updating a running component is separate from its lifecycle hooks. A change is
first **assessed** (a pure answer about what boundary it needs), then
**applied** at a boundary the graph establishes. `UpdateBoundary` is stored as
`ComponentUpdateMode`:

| Boundary | Stored mode | What happens |
|---|---|---|
| `Pause` | `InPlace` | The same object is updated inside a completed pause |
| `Stop` | `Restart` | The same object is updated after `stop`, then restarted as required |
| `Replace` | `Recreate` | The old object is disposed and a new one constructed |

The plan follows from the fingerprints the component's `declare` returned for
its current and proposed configuration (spec 7.3,
[`engine/update_plan.rs`](../src/graph/engine/update_plan.rs)):

| Class of change | Plan | The live object may lower it to |
|---|---|---|
| State fingerprint changed, or the fingerprint version | `Recreate` with `Rebootstrap` when the factory rebuilds its state (`supports_state_reconstruction`) and the component gets a starting state (its `bootstrap` setting, else an input that gives one); otherwise `Recreate` with `Reset` | Nothing: the data policy never changes |
| Runtime fingerprint changed only | `Recreate` with `Preserve` | `Restart`, preserving |
| Neither | `Recreate` with `Preserve` | `Restart` or `InPlace`, preserving |

DrasiLib adds the graph facts a plugin cannot see: a change of the stores
bound to the component is a state change, and a change of its input bindings
is a state change for a component that rebuilds state from its inputs (a
runtime change for one that binds its inputs when it is built). A kind
without fingerprints gets the fallback over its stored specification, in which
every change is a state change. Records keep the fingerprints the plugin
declared (`ComponentRecord::fingerprints`), and the class is the larger of the
stored specifications' and the recorded fingerprints'. The live object is
asked through its optional `ComponentManagement` (`management()`) when idle,
and through `ComponentManagement::live_assessor` while it runs (`LiveAnswer`);
one that cannot be asked (busy, or not built) takes the cheapest boundary its
kind declares (`ComponentFactory::live_update_modes`), checked again at apply.
There is no factory planner: a configuration the factory's `validate` refuses
is refused before acceptance. `validate_update_plan` then checks the data
contract: `Reset` needs `Recreate` of the same implementation; `Rebootstrap`
needs a factory that rebuilds state, `Recreate` and stable bindings. Plugins
compute their fingerprints from their schema marks and take live changes
through the instance's `PluginManagement`.

**A Reset erases the component's own state and keeps the graph's.** The
replaced object is disposed with `DisposeReason::Replacement` and
`StateIntent::Erase` (`graph::engine::replaced_state`): its component and
processing state, a delivery reaction's business state and the plugin's
external state go. What the graph keeps for the component stays: its input
positions and delivery progress, its output sequence and incarnation, its
source progress, and its admission journal with the state committed with it.
A Reset needs no reconstruction support from the factory.

**Rebuilds cascade.** A producer rebuilt from its inputs (a plan that rebuilds
or resets its data, or a recreation of a component that keeps its state on a
memory store) has every subscriber rebuilt with it, and so on down the graph,
each planned in the same change (`cascade_rebuilds` in
[`runtime/update_planning.rs`](../src/management/runtime/update_planning.rs)).
A subscriber that keeps state rebuilds it from its inputs' starting state, or
empty without one; one that keeps none but takes a starting state from the
producer is recreated and takes a new one; one that takes changes only
follows the rebuilt producer. The cascade crosses isolation boundaries: a
generated bridge reaction that takes a new starting state has its bridge
source in the other instance recreated to serve it.

The configuration owner commits the current and proposed recipes, the plan and a
stable operation ID as pending intent before any effect
([`management/updates.rs`](../src/management/updates.rs)), and confirms
completion through the configuration store before processing resumes. Unfinished
intent survives a process restart; historical snapshots never replay an update
authorization.

At apply time the graph assesses the change again. If the change needs a
stronger boundary than the accepted plan, `apply` is refused with
`ApplyError::Refused { now_requires }`.
`ApplyError::Refused` and `ApplyError::Failed` leave the object unchanged.
`ApplyError::Damaged` quarantines it: the graph reports the component as failed
and does not replace it automatically, and its later stop, for example during
removal or shutdown, uses `StopMode::Abort`. An interrupted apply is never
retried on the same object, and applying the same operation ID twice is a
no-op. After a successful apply, the instance's description must equal the
factory's declaration for the proposed configuration (see
[Where declarations come from](#where-declarations-come-from)). A retained object
whose update changes its declared guarantees must therefore report the new
description; otherwise the update fails like a mismatched construction. Managed
updates never use an opaque replacement object or a one-off callback.

A definition apply or merge, a partial edit and `update_continuous_model_by_*`
submit changes through this path; use `rename_component_by_id` for a
name-only change. See `apply_component_update` in
[`engine/controller/launch.rs`](../src/graph/engine/controller/launch.rs) and
[`runtime/update_planning.rs`](../src/management/runtime/update_planning.rs).

### Removing a component

`DrasiLib::remove_component(id, ComponentRemoval { .. })`
([`src/management.rs`](../src/management.rs)) removes a source, query or
reaction by UUID through the configuration owner and waits until it has stopped
and everything it holds is erased. It returns an `AcceptanceReceipt`.

| `ComponentRemoval` field | Meaning |
|---|---|
| `request_id` | Idempotency key. A retry with the same ID and options returns the original receipt, even after the component is gone; a different operation under the same ID conflicts. `None` allocates a fresh ID. |
| `expected_revision` | Reject the removal unless the accepted configuration is at this revision |

A component that others depend on is rejected with "Depended on by: …"
(`remove_requested` in
[`runtime/configuration.rs`](../src/graph/runtime/configuration.rs)), except a
host's own component, which loses that input in the same change. The per-kind
`remove_source_by_*`, `remove_reaction_by_*` and `remove_continuous_model_by_*`
operations erase the same way.

**Deleting a component erases its data.** A component's state (settings,
positions, cursors, cached and indexed data) lives as long as the component.
Every deletion (an apply that omits it, a merge or partial-edit removal,
`remove_component`, `remove_*_by_*`) is a stop, then `dispose` with
`StateIntent::Erase`, never a directive or a flag; restart, recreate and
replace keep state, except for a Reset. DrasiLib and the Host erase what they
keep for the component (stored state, checkpoints, progress, read positions,
recovery metadata, its admission journal) and call its `dispose`, which is a
no-op for a component that owns nothing. A process that opens with an erase
pending for a component it never built first builds it, unstarted, from the
journaled change that deleted it (`Driver::unbuilt_erasures`).

### Orphaned data is pruned at start

Data can outlive its component when an erase never ran, for example after a
crash between the configuration commit and the erase, or when a component
keeps state on a memory configuration store whose IDs change at the next
start. Orphan pruning ([`management/pruning.rs`](../src/management/pruning.rs))
removes it:

- Every `DrasiLib::start`, once reconciliation returns, starts a background
  run and never waits for it; `DrasiLib::pruning_status` and
  `pruning_updates` report what it found and did. An instance with no
  configuration of its own (an isolation child) skips it.
- Each persistent declared store keeps this instance's **owner record**
  (scope `owner-record`): every component ID, generated-resource owner and
  query helper the configuration has had, with the external-state kind of
  components whose factory offers `ComponentFactory::owned_state`. Only an
  owner the record names and the configuration no longer has is an orphan,
  so another instance's data in a shared store is never touched.
- Stores list their partitions (`StateStore::inventory`; a store that
  cannot is reported `Unlisted` and nothing in it is pruned) and erase them
  (`StateStore::erase_owner`). External state is listed and erased through
  a live component of its kind; a removed owner of a kind no live component
  can reach is reported `Unreachable`.
- A journal holding admitted writes its subscriber has not completed, and
  delivery progress with an unconfirmed delivery, are kept and reported at
  every start, never erased; an operator removes them with `retire`.
- One erase at a time. An owner leaves the record only when nothing of it is
  left in any store, so a crash part-way through resumes at the next start.

### Isolation groups run in child instances

A component's `isolation` field names the **isolation group** it runs in: a
child `DrasiLib` instance in its own process, shared by every component of the
group. The parent stores the whole graph, assigns every name and ID and
computes one configuration change;
[`management/isolation.rs`](../src/management/isolation.rs) projects the
desired state onto each instance's share. The parent's graph runs its own
share, and an `IsolationHost` (`DrasiLibBuilder::with_isolation_host`) runs
each group's child and sends it its share, with the one-time directives for
its components. A child keeps no configuration of its own: it applies the
operations that make its configuration the share
(`DrasiLib::apply_operations`) without compiling anything. Without an
isolation host, a definition with `isolation` is refused at the field.

Data crosses an isolation boundary through a **bridge pair** the compiler
generates for each such connection
([`compile/isolation.rs`](../src/definition/compile/isolation.rs)): a bridge
reaction beside the producer and a bridge source beside the subscriber, both
generated components with the subscriber as their origin, so they keep their
IDs while the subscriber keeps the input, and an export never writes them. A
bridge is volatile: a `qos` or `retained` pipe, an admission journal, control
inputs, a bootstrap provider and a snapshot reader do not cross; starting
state does. [`drasi-instance-host`](../../components/instance-host/README.md)
is the host that supervises child processes on Unix; the bridge transport is in
[`bridge-common`](../../components/bridge-common/src/lib.rs).

### Host-owned components

A host can add components of its own for a feature it provides
([`management/hosted.rs`](../src/management/hosted.rs)). A host declared with
`DrasiLibBuilder::with_host_owner` changes them with
`DrasiLib::apply_host_change(HostChange { owner, put, remove })`, one
configuration change recorded with its owner (`ConfigurationChange::owner`)
and stored as `ComponentRecord::owner`. Their names begin with the owner's
prefix. An author's apply, merge or preview never matches, adds, updates or
removes one, and an export leaves them out; when an author's change removes or
renames a component one reads, the same change drops or keeps that input
(`Driver::rehost`). `apply_desired_state` and snapshot restore are whole-state
and carry owned parts as given.

### Removing durable state needs more than a stopped status

Replacing a persistent resource can destroy the only path to unconfirmed work.
Before accepting such a change, supported retirement paths require the instance
to be successfully stopped and its applied topology to equal the accepted desired
topology. They verify pending obligations under the storage gates and hold the
owners against restart or rebinding through the decision.

The race to prevent is: inspect "empty," release the lock, accept new work, then
replace the resource based on the stale observation. Retirement holds the proof
stable instead.

For a managed query, output journal and subscriber, the procedure is:

1. Stop admitting application input at a known boundary, account for scheduled
   work and let required subscribers finish pending output.
2. Await a successful `DrasiLib::stop()` and verify that the accepted and applied
   topologies agree. A timeout is not a stopped instance.
3. Read the desired revision and submit the complete changed definition with
   `apply_desired_state(expected_revision, request_id, desired)`.
4. Management obtains graph freezes and storage, journal, subscriber and bootstrap
   retirement guards **internally**. The application does not build a proof
   object.
5. Management commits the desired configuration and the receipt, then loads the
   authoritative state to decide whether to retire or resume the held owners.
   After uncertainty, resolve the same request ID; do not issue an unrelated
   replacement or restart old owners because a call returned an error.

If the configuration commit is uncertain, those protections stay held until
authoritative resolution. A confirmed rejection can resume the old owners; an
accepted retirement requires the affected generations to be reconstructed or
removed. Dropping an unresolved lease does not resume them.

A query reset or deprovisioning starts a new output history rather than reusing
one. It records an in-progress reset before clearing anything, so an interrupted
wipe is refused at recovery rather than resumed from partial state. The restarted
sequence numbers are published under a strictly newer output generation, so a
subscriber that deduplicates on identity, generation and sequence cannot mistake
new results for old ones. Recovery treats only a readable, absent or different
configuration hash as a configuration change: a storage error while reading it
fails recovery instead of authorizing an automatic reset. See the query
plugin's [`recovery.rs`](../../components/query-common/src/recovery.rs).

`AutoReset` is a recovery policy of the receiving query that requires bootstrap.
It is not a general error handler or a source reset, and it cannot discard bound
durable output destinations: pending output must complete and those destinations
must be unbound first. A new query configuration or directory name cannot erase
those obligations.

Explicit data-loss authorization is the request's one-time `retire`
directive, bound to the revision the change was computed against and recorded
in its journaled change and receipt, never in the desired state. It permits
removal of the complete recovery domains the request changes, not in-place
reuse, data deletion or invented handling acknowledgements, and it cannot
excuse incomplete cleanup.

Read [`management/transitions.rs`](../src/management/transitions.rs) with
[`engine/retirement.rs`](../src/graph/engine/retirement.rs) and the
relevant storage or delivery retirement owner. The
[managed-resource integration tests](../../lib-integration-tests/tests/managed_resources.rs)
and [management tests](../../lib-integration-tests/tests/management.rs)
cover failures that a successful configuration round trip would miss.

## Plugin hosting without a second executor

There is one plugin interface, versioned by the plugin ABI (0.1.0). Plugins expose sources, continuous models, reactions, services,
bootstrap providers and provider factories directly; the Host refuses a library
of any other ABI. See the [plugin architecture](../../components/plugin-architecture.md).

Hosting transports operations as opaque handles with poll, wake, cancel
and release behavior. The Host drives those operations under the same graph
lifecycle rules. The SDK supplies an owned I/O runtime for timer and socket
drivers; it does not run another graph executor or spawn processing futures.

**Case: invalid plugin data.** A source emits a malformed canonical
record, an undeclared output port or an unowned stream. Decode and validate the
data at the Host boundary, and check the output schema, port, stream and emission
sequence before graph forwarding. A receiving query also validates its input's
producer progress before accepting its ordering authority. Record a typed failure
on the affected component and generation; silently dropping bad data or turning
it into an empty batch can falsely advance progress. Independent branches and the
controller stay available. This is a component or protocol failure, not
automatically a graph-driver failure.

Rust futures, trait objects, `Arc`s, allocator ownership and runtime internals
never cross the C ABI. Producer-owned buffers are released by their producer.
Envelope decoding reconstructs validated owned objects; a temporary borrow
of wire bytes must not outlive its buffer owner. Libraries stay loaded for the
life of the process. These are trusted in-process plugins, not sandboxed workers
or hot-unloadable code.

Optional transaction, source admission, bootstrap, progress and delivery services
are mediated by Host-owned, revocable capabilities. For example, a transactional
plugin step sends storage requests through a mailbox that the Host services
inside the borrowed transaction. The Host never extends a borrowed Rust context
to an invented static lifetime, and a late callback after cancellation fails
rather than reaching a replacement's storage.

Snapshot consumption is an optional per-input capability. A reaction returns a
`SnapshotReader` (required method `replace_snapshot`) from
`Reaction::snapshot_reader(port)` (`PluginReaction::snapshot_reader`
for a plugin) only for an input whose handler replaces
state; its presence is fixed at construction and involves no I/O. For a
plugin, factory metadata `snapshot_inputs` must list exactly the ports that
return a handler, and the SDK checks this at export and activation. A snapshot
sent to any other port is rejected. Multi-port reactions, custom schemas and several
subscribers keep working.

For scheduling and lifetime changes, start with the
[plugin SDK design](../../components/plugin-sdk/README.md), then
[`host-sdk/src/plugins/proxy.rs`](../../components/host-sdk/src/plugins/proxy.rs)
and [`factory.rs`](../../components/host-sdk/src/plugins/factory.rs). For
capability changes, follow
[`transaction.rs`](../../components/host-sdk/src/plugins/proxy/transaction.rs),
[`admission.rs`](../../components/host-sdk/src/plugins/services/admission.rs),
[`bootstrap.rs`](../../components/host-sdk/src/plugins/bootstrap.rs) or
[`delivery_reaction.rs`](../../components/host-sdk/src/plugins/proxy/delivery_reaction.rs). Keep the
[plugin ABI](../../components/plugin-abi/src/lib.rs) separate from the
graph's in-process types.

### Plugin ABI versions and load-time checks

[`plugin-abi/src/lib.rs`](../../components/plugin-abi/src/lib.rs)
defines the compatibility rule:

| Constant | Value | Meaning |
|---|---|---|
| `ABI_VERSION` | `0.1.0` (`ABI_MAJOR` 0, `ABI_MINOR` 1) | Version of the interface. Before 1.0, every minor version is breaking, so a host accepts only its own major and minor (`accepts_abi_version`). From 1.0, it will accept the same major with an older or equal minor. |
| `ABI_MAGIC` | `DRASICG0` | Identifies a ComputationGraph table header |
| `WIRE_VERSION` | `1` | Version of the MessagePack messages exchanged through the tables |

Every table starts with a `Header` (magic, major, minor and size). The Host
validates the header, and that the size matches the accepted minor's layout,
before reading the rest of the table or making any callback. Metadata is limited
to 1 MiB and a message to 64 MiB. In practice, hosts and plugin libraries must be
built from the same revision until 1.0.

`export_plugin!` embeds the marker `drasi-plugin-abi=<ABI_VERSION>` in every
library, so build, publication and registry tools can identify a binary's ABI
without loading it. Plugin crates also declare `[package.metadata.drasi-plugin]`
with an explicit `abi-version`; tools never infer an ABI from a package
version.

Capabilities are extension tables listed once in
`drasi_plugin_abi::extensions!`: `configuration`, `info`, `telemetry`,
`batching`, `recovery`, `position_policy`, `activation_credentials`,
`source_schema`, `output_reads`, `output_follow`, `management`,
`bootstrap_coordination`, `bootstrap`, `providers`, `delivery_reaction` and
`owned_state`, each exported as `drasi_plugin_<name>` and versioned by the ABI
version in its header. A library exports every table, and a Host refuses a
library that lacks one. A declared capability whose callbacks a table lacks is
refused, and an unsupported capability is never treated as an empty result.
`position_policy` needs no declaration: the Host reads it for every component.

### Factories, descriptions and Host services

A plugin library implements the SDK's `Factory` trait
([`definition.rs`](../../components/plugin-sdk/src/definition.rs)) for each
component kind it exports:

| Method | Required | Purpose |
|---|---|---|
| `metadata()` | Yes | `FactoryMetadata`: implementation identity, role, configuration version and schema, ports, reaction completion, capabilities, the kind's four capability lists (`kind_capabilities`) and the fingerprint version |
| `configuration()` | Yes | The configuration schema: every field with its type, meaning, default and supported values, and the change marks fingerprints are computed from |
| `declare(&DeclareRequest)` | Yes | The pure instance declaration (claims within the kind's lists, relational facts, optional fingerprints; without them the SDK computes them from the schema's change marks), from the configuration, descriptor and the claims of bound resources, plus the factory's own refusals ([Component descriptions](#component-descriptions-and-connection-checks)) |
| `create(&CreateRequest, ControlSender, ServiceBindings)` | Yes | The single configuration-only constructor. It must carry an accepted `update_directive` into the new object or reject it. I/O belongs in lifecycle and processing, not here. |
| `activation_credentials()` | When `HostServices::activation_credentials` is declared | Names the endpoint that credentials are acquired for |
| `bootstrap_coordination()` | When `HostServices::bootstrap_coordination` is declared | Creates the source's bootstrap coordinator |
| `owned_state_inventory()` | When `Capabilities::owned_state_inventory` is declared | Lists and erases the external state the kind's components own, for [orphan pruning](#orphaned-data-is-pruned-at-start) |
| `supports_query_instrumentation()` | No | Opts into evaluator and phase instrumentation |

`PluginComponent::configuration` is required; the Host validates it against the
factory schema at construction and uses it for update planning and
reconstruction.

`Capabilities::services` (`HostServices` in
[`metadata.rs`](../../components/plugin-sdk/src/metadata.rs)) is the
one declaration of the Host services a factory's components are constructed
with. The Host binds any subset of the declared services and passes them
together to `create` as `ServiceBindings`. The Host-owned delivery and
indexed processing are always bound when declared.

| Service | Allowed roles |
|---|---|
| `source_progress` | Source |
| `source_admission` | Source with a single output |
| `output_snapshot_reads` | Reaction or continuous model |
| `delivery_reaction` (Host-owned delivery) | Reaction, validated by its `DeliveryReactionMode` |
| `reaction_batching` | Reaction |
| `bootstrap_coordination` | Source that declares `source_progress` |
| `activation_credentials` | Any role, with an `activation_credentials()` endpoint |

Contradictory combinations name two owners of the same fact and are refused:
`source_admission` with `source_progress`; `delivery_reaction` with `reaction_batching`; and
`bootstrap_coordination` without `source_progress`.

`PluginDefinition::new` (and `new_with_bootstrap` for libraries that also export
bootstrap factories) checks the library when it is defined, so a broken plugin is
refused at load rather than at first construction. It refuses a library with no
factories, conflicting plugin provenance, invalid metadata or service
combinations, a factory-level implementation (credential endpoint, bootstrap
coordinator or owned-state inventory) that is present without being declared or
declared without being present, a configuration field without a description, and
duplicate bootstrap factories. The developer guide covers the author's side in
[Implement the factory](developer-guide/README.md#implement-the-factory) and
[Declare Host services](developer-guide/README.md#declare-host-services).

### Producer position policy and input progress

The optional `position_policy` extension exposes a producer's retained
position comparator. It needs no manifest declaration; the Host reads it once
at construction for any component whose library exports it and attaches the
policy with `ComponentRecovery::with_subscriber_positions`.

The source returns one stable, immutable position-policy handle. Comparisons can
run outside the component's mutable-operation lock, including while an I/O
operation is pending. Both arguments use the source's checkpointable position
format, bounded to 65,536 bytes. Keep comparator errors; a comparator panic
quarantines the instance and wakes waiters. Queued input can keep the
comparator after the component is removed, so the producer-owned handle and the
loaded library must outlive every such use.

The optional `input_progress` slot binds an eligible component's own
upstream-facing handled-input owner. The Host attaches the volatile contract,
but the handle never enters the plugin and direct proxy calls never publish it.
Refuse to convert a tracked instance into a transactional participant.

A `sourceProgress` recipe names the owning query's index resource (`indexes`)
and declares it as its only dependency. The progress handle declares that
resource's durability. A query refuses a `source_progress` binding whose
declared durability differs from its state store's. A query binds its own
owner to `source_progress`, and an eligible standalone continuous model or Handled
reaction binds its own owner to `input_progress`. A source's `source_progress`
binding is different: the Host creates the source's own port view and the
optional binding names the StateStore resource that keeps it. The
[Host SDK guide](../../components/host-sdk/README.md#handled-input-progress-and-position-policy)
also distinguishes canonical secret references from literal Server graph
configuration. The Host's comparator handling lives in
[`input_position.rs`](../../components/host-sdk/src/plugins/services/input_position.rs);
data-only contracts are in
[`drasi-contracts`](../../components/contracts/src/graph/input_position.rs).

### Input bindings and component-owned resources

A reaction or continuous model opts into `Capabilities::binds_inputs` when it needs
producer identity. The Host supplies `CreateRequest::inputs` from the declared
edges: input port, output component and port, and stream. It holds construction
until the streams are bound and reconstructs the component when relevant bindings
change. `Capabilities::input_binding_updates` instead delivers the current
bindings before start and processing, without reconstruction. The plugin must not
infer identity from a stream's spelling, a record namespace or an inherited
annotation. Multi-output producers use explicit aliases through the shared
`OutputAliases` and `ReactionOutputs` helpers
([`graph_view.rs`](../../components/contracts/src/data/graph_view.rs)).

This is how the HTTP, gRPC and SSE reactions consume ordinary graph data from
sources, continuous models and queries without treating them all as query results. The
application reaction remains a separate, query-facing
boundary.

Plugin-private clients, sockets and workers stay owned by the component.
Declared storage, progress, bootstrap and identity services keep the graph's
explicit ownership, borrowing and dependency rules. Independent plugin libraries
use the worker ownership helpers in `drasi_contracts::workers`;
Host code uses `drasi_lib::workers`. A plugin should not
depend on the query runtime just to spawn and join an owned I/O worker.

### Output read services

The `output_reads` and `output_follow` extensions expose each output's
registered providers independently of pending `next` or `transform` work.
Factory metadata (`output_snapshots`, `output_replays`, `output_follows`,
`output_queries`) must match the registrations captured, without I/O, at
construction. An unsupported extension is not an empty read result.

Reads are served only while the component is started. The Host opens an owned
transfer, captures one provider observation and pulls bounded pages until the
advertised record or envelope count is complete, so a complete snapshot, replay
or query view has no transport-wide size cap. Pages target 1 MiB, hold at most
1,024 items and must fit in 16 MiB; an individually oversized record or envelope
is an explicit `OutputReadLimit` error, never truncation. Single-message requests
stay limited to 16,384 snapshot records or 1,024 replay envelopes. At most 16
in-flight reads, 16 transfers and 16 follow leases are active per component, and
excess requests report busy. Stop, restart, replacement and release fence every
read, close every follow lease synchronously and release captured transfer
state. A follow item stays owned until the Host acknowledges it, so cancelling a
completed but unobserved reply cannot lose it. These are bounded volatile
handovers, not durable subscribers.

A separate, read-only **output-snapshot service**
(`HostServices::output_snapshot_reads`) lets an opted-in reaction or continuous model read
an allowed set of outputs through `HostOutputSnapshots`.
`PluginOutputSnapshotsResource` supplies the Host's endpoint allow-list and
limits, and construction binds it to the output catalogue. The service streams
validated full records from one captured snapshot, one bounded operation at a
time. It grants neither graph ownership nor writes, and it does not establish an
atomic snapshot-plus-live follow. The SSE reaction uses it. Do not confuse it
with exporting a component's own providers or with accepting incoming recovery
snapshots.

See the
[SDK read and binding contracts](../../components/plugin-sdk/README.md#optional-per-output-snapshot-replay-follow-and-query-readers)
and the [in-process reader model](#reading-state-without-running-another-query).
Optional negotiation does not imply that every loaded library implements every
service.

<a id="activation-credentials-preserve-per-start-identity-behavior"></a>

### Activation credentials are resolved for every start

A factory that declares `HostServices::activation_credentials` describes its
hostname and port through `Factory::activation_credentials()`
(`ActivationCredentialEndpoint`), without I/O. The Host binds an
`IdentityResource` under the `identity` dependency, backed by an identity
provider plugin; provider construction stays outside the component's
library. The separately negotiated `activation_credentials` construction
envelope sets `CreateRequest::activation_credentials_bound`; that marker is
skipped by serde and cannot be set through the base wire request. A bound
construction may omit literal credentials, but it cannot substitute dummy values
or read credentials.

`identity` recipes name a provider plugin instance or a factory the graph
constructs ([provider plugins](../../components/host-sdk/README.md#provider-plugins-secret-stores-identity-providers-and-index-providers)).
An error never falls through to another provider or to literals. Without the
binding, literal-only behavior is unchanged. Credentials are acquired again for
**every activation**, and a component can request fresh ones during the
activation (`HostServices::credentials`); constructor-resolved configuration
references alone do not refresh credentials.

The resolved username and password or token reach the component through the
normal START operation, in `StartContext::credentials()` (or
`take_credentials()`). An erasing dispose of such a component receives freshly
resolved credentials in `DisposeContext::credentials()`, because erasure may need
to reach the external system even when the component never started in this
process. Each credential field is limited to 64 KiB; rejected, oversized or
certificate credentials fail before startup, and a cancelled resolution
cannot later start a replacement. Diagnostics are redacted. Credentials belong to
private activation state only, never to `configuration()` or saved recipes.

A coordinated source and its coordinator require the same Identity resource. This
does not add bootstrap authentication to a connector by itself. See the
[SDK contract](../../components/plugin-sdk/src/providers/activation_credentials.rs),
[Host resolution](../../components/host-sdk/src/plugins/services/identity.rs)
and [shared recipe](../../components/host-sdk/src/management/providers.rs). Prove
rotation against a real database by changing its password or token source on the
same stopped and restarted component, not by constructing a new object.

A trait implemented by an in-process Rust component does not automatically exist
across FFI. Test separately built libraries and real capability negotiation, not
only Rust mocks in one binary.

### Test plugins with the conformance kit

The SDK's `testing` module (feature `test-support`, never enabled by plugin
libraries) drives a factory through the lifecycle scenarios every production
source and reaction must pass:

| Suite | Plugin supplies | Scenarios |
|---|---|---|
| `SourceConformance` | A `SourceProbe` that offers one event to the source from outside | Start, stop and restart; real Pause gating or an explicit `unsupported`; Drain and Abort stops; cancelled starts; idempotent erasing disposal; configuration round trips; the update-planning matrix |
| `ReactionConformance` | A `ReactionProbe` that builds inputs and observes the destination | Start, stop and restart; Pause; Drain and Abort; retrying a failed input without a restart; idempotent erasure; configuration round trips; the update matrix and live updates |

`SourceConformance::new` and `ReactionConformance::new` wrap a linked `Factory`. The
Host SDK's `plugins::conformance::LoadedTarget::load(path, implementation)`
(Host SDK feature `test-support`) supplies a target that drives a built dynamic
library through the exported C ABI, using the same proxy as a host graph. The
same scenarios and probes therefore cover the linked and the loaded path; only
live update application needs the linked factory. See
[`testing.rs`](../../components/plugin-sdk/src/testing.rs),
[`conformance.rs`](../../components/host-sdk/src/plugins/conformance.rs) and
[Test a plugin with the conformance kit](developer-guide/README.md#test-a-plugin-with-the-conformance-kit).

### Server and process hosting keep the same instance boundary

Drasi Server hosts the instances its configuration lists, each owning its own
`DrasiLib` and ComputationGraph. Each instance is one graph definition, written
inline (`definition`) or in a file (`definitionFile`), with its run's
`parameters`, an optional `configurationStore` (`{kind: redb, ...}`) and
`predictableComponentIds`. Without a configuration store the definition seeds
the instance at every start; with one, only when the store holds no
configuration, and changes then go through the API. The REST API exports,
applies, merges and previews definitions with the same directives as
`apply_definition` and reads the configuration-change journal
(`/api/v1/instances/{id}/definition`, `/changes`). Query results reach an
application only through its reactions. An instance's `running` flag is not
every node's readiness, and separate instances do not produce one atomic
inventory or progress snapshot. The
[Server guide](https://github.com/drasi-project/drasi-server/blob/agentofreality-parallel-computation-graph/README.md#instances)
documents those boundaries.

For process separation, the [instance host](../../components/instance-host/README.md)
runs a normal `DrasiLib` in each process, and
[bridge components](../../components/bridge-common/README.md)
carry data between them; an isolation group's child instance and its
generated bridge pairs are the configured form (see
[Isolation groups run in child instances](#isolation-groups-run-in-child-instances)). This is process hosting, not a special remote node
executor. Child-process ownership, bridge delivery and storage recovery remain
distinct. In-process plugins are trusted code; an ABI panic guard does not
isolate aborts or memory faults.

The bridge carries one graph-change format for source, continuous model and query
data, including complete source transactions. Its element-namespace allow-list
must name the exact derived output datasets as well as the permitted physical
source prefixes; query metadata grants no broader authorization.

<a id="current-source-adoption-and-subscriber-boundaries"></a>

### Plugin families

The [plugin catalogue](../../components/PLUGINS.md) lists every
library and its factories, and each plugin's `README.md`, `DESIGN.md` and
`CONFIGURATION.md` own its detailed behavior:

| Role | Plugins |
|---|---|
| Sources | HTTP, gRPC, OpenTelemetry, PostgreSQL, MySQL, SQL Server, SQLite, bridge, counter, mock |
| Bootstrap providers | HTTP, PostgreSQL, MySQL, SQL Server, SQLite |
| Continuous models | Query, middleware, view, arithmetic, policy, optimization, geometry |
| Reactions | HTTP, gRPC, SSE, log, capture, profiler, bridge, and stored-procedure reactions for PostgreSQL, MySQL and SQL Server |

A few boundaries matter to `drasi-lib` maintainers:

- The database sources expose separate factories for row and whole-transaction
  output, for example `drasi.source/postgres-changes` and
  `drasi.source/postgres-transactions`. Row and whole-transaction positions stay
  distinct; a new factory identity is not permission to reinterpret stored
  state.
- The PostgreSQL source never creates or drops an external replication slot;
  coordinated providers create and own their own slots
  ([design](../../components/sources/postgres/DESIGN.md#slots)). A late
  subscriber's snapshot and a returning subscriber's catch-up read from
  temporary slots, so the source's stream and its other subscribers are not
  touched.
- The MySQL stored-procedure reaction verifies session ownership through a
  per-connection nonce before issuing `KILL`; a persistent server UUID and a saved
  numeric connection ID are not enough after a restart that reuses IDs
  ([`session.rs`](../../components/mysql-common/src/capture/session.rs)).
- Live SQL Server qualification is explicitly deferred
  ([CW-78](computation-graph-remaining-work.md#cw-78)); its unit, metadata and
  compile-only checks do not replace it.

RocksDB-backed admission QoS, retained inputs and shared journals have
process-crash coverage with eager and paged storage on both Tokio runtimes. The
[input crash matrix](../../lib-integration-tests/tests/input_crash_recovery.rs)
checks pending accepted frames, lost admission replies and reconstruction before
and after the query commit against exact identities, progress and outputs. It does
not qualify every provider and connector combination or power-loss behavior.
HTTP snapshots gain no durable or atomic replay guarantee, and a handled procedure
call is not an exactly-once external effect.

## Observability

`drasi-lib` produces component **logs**, **traces** and **metrics**, plus a
bounded **lifecycle-event history**. They observe components; they never own
membership, processing or lifecycle. The code is in
[`observability/`](../src/observability) and in
[`drasi_contracts::telemetry`](../../components/contracts/src/telemetry.rs),
which holds backend-neutral definitions, collection policy and the execution
context, and installs no subscriber, recorder or exporter. The application side
is in the developer guide's
[Set up logging](developer-guide/README.md#set-up-logging) and
[Enable observability in your application](developer-guide/README.md#enable-observability-in-your-application);
the span and metric catalogue is in the
[telemetry reference](../../docs/reference/telemetry.md).

| Module | Owns |
|---|---|
| [`component_log.rs`](../src/observability/component_log.rs), [`log_runtime.rs`](../src/observability/log_runtime.rs), [`tracing_layer.rs`](../src/observability/tracing_layer.rs) | Component log capture. `ComponentLogLayer` routes events inside component spans to per-component streams in `ComponentLogRegistry`; `ComponentLogRuntime` owns the bounded capture worker. |
| [`event_history.rs`](../src/observability/event_history.rs) | Bounded lifecycle-event history and live event streams |
| [`telemetry.rs`](../src/observability/telemetry.rs) | `TelemetryOptions` and the per-graph `GraphTelemetry` policy |
| [`operations.rs`](../src/observability/operations.rs), [`queues.rs`](../src/observability/queues.rs), [`worker.rs`](../src/observability/worker.rs), [`handled_branch.rs`](../src/observability/handled_branch.rs) | Spans and metrics at graph-owned operation boundaries, for physical queues and workers, and handled-branch latency |
| [`plugin_telemetry.rs`](../src/observability/plugin_telemetry.rs), [`plugin_spans.rs`](../src/observability/plugin_spans.rs) | Plugin telemetry and `PluginSpanCollector` |

### Logs are independent of telemetry

Logging does not depend on the telemetry profile. When the application does not
call `with_component_logging`, `DrasiLibBuilder::build` calls
`init_default_subscriber()`. Once per process, that installs a `log` bridge
(`LogTracer`) and a global subscriber combining the capture layer with a
formatter that writes to standard output, filtered by `RUST_LOG` (default
`info`). Every default instance shares that service, and shutting it down is
final for the process (`LoggingError::Closed`). If the host has already
installed a logger or a subscriber, `build` fails with `LoggerConflict` or
`SubscriberConflict`. Such a host creates the capture with
`init_component_logging()`, composes `logging.layer()` into its own subscriber,
configures its `log` bridge and passes the runtime to `with_component_logging`.

Each component keeps 100 messages of log history and a live channel of 256, and
the capture queue holds 10,000 records. `ComponentLogRuntime::shutdown(timeout)`
closes admission, drains accepted records and joins the worker; `flush()` waits
without closing; `losses()` reports records dropped because the queue was full or
closed. Log capture, subscription and removal use the same component role
(`ComponentRole`), derived from the graph node; a query uses `ContinuousModel`.
Events and graph inspection expose `role` and `kind`; metric labels are
`component_role` and `component_kind` (the kind string or `none`).
Operation spans carry the kind string in `component_kind`, not a separate
implementation field; log-routing spans use `component_role`.
Plugins log through the `log` facade, and the
Host keeps each record's original timestamp, target, safe fields and trace
context in `LogMessage::metadata`.

### Traces and metrics are runtime-only policy

`with_telemetry(TelemetryOptions)` on `DrasiLibBuilder` (or on `GraphBuilder`
for a direct graph) sets collection policy. It is not part of graph snapshots,
and a graph definition's `instance` settings can name a profile.

| `TelemetryProfile` | Collects |
|---|---|
| `Off` (default) | No traces or metrics; logs are unaffected |
| `Basic` | Source publication, processing, reaction handling, bootstrap, scheduled and replay attempts, reaction workers, lifecycle operations and control requests |
| `Debug` | `Basic` plus operation detail: query phases and commits, pipe acceptance, output confirmation and acknowledgements |
| `Persistence` | `Basic` plus supported persistence detail |

`TelemetrySettings` adjusts a profile: tracing or metrics on or off, exclusions
and root sampling. Resolution (`TelemetryOptions::resolve`) makes `build` fail
rather than run with a hidden gap:

- enabled metrics need a host-owned `MetricRegistrationContext`
  (`with_metric_context`); share one context per recorder;
- enabled telemetry on a direct graph needs an explicit, stable instance ID, and
  telemetry can never override a library instance's identity;
- distributed tracing needs a `TraceContextAdapter`. The `otel-context` feature
  provides `OpenTelemetryContextAdapter`, `OpenTelemetrySpanProcessor` and
  `TelemetrySampler`, aligned with OpenTelemetry 0.33.1 and
  `tracing-opentelemetry` 0.34.0; exporters stay host-owned.

Framework telemetry has **one owner per callback, publication or acceptance
boundary**. Keep handling separate from acceptance, batch collection outside
handling, and evaluator time outside hooks and commit. Queue series belong to
physical owners (a shared ranked or QoS queue counts once), not to edges. Never
derive counters from coalesced inspection watches, and never sample metrics with
traces. The snapshot-oriented [`metrics/`](../src/metrics) module and the
inspection APIs are separate views and do not depend on the profile.

### Execution context travels beside the data

`ExecutionContext`
([`execution.rs`](../../components/contracts/src/telemetry/execution.rs))
is a transient carrier of trace context. `InputEnvelope`, `OutputEnvelope` and
`EnvelopeMessage` carry it beside the change envelope, so the immutable data
stays free of tracing state. A source creates it from incoming W3C headers
(`ExecutionContext::from_w3c_headers`; missing headers clear the context, and
malformed ones are reported and ignored so tracing cannot reject valid data) or
uses the default. A continuous model copies its input's context onto its outputs, and
the graph parents each operation's span on it. A batch gets one shared parent
when all inputs share a trace, or bounded links otherwise (`BatchTraceParent`,
128 links and 64 KiB by default).

The context is never persisted with the event. Retained pipes keep it in memory
beside their entries, and the boundary uses an explicit transport
encoding (`ExecutionContext::encode`). After a restart, replayed data carries no
trace parent, and scheduled attempts always start new roots.

### Plugin telemetry

Plugin libraries report spans, metrics and logs through the `telemetry` extension
table (`drasi_plugin_telemetry`) and the `logging` symbol
(`drasi_plugin_logging`). The Host binds each library's
telemetry to the owning instance, graph and component
(`ConstructionContext::plugin_metrics`; direct constructors outside graph
construction enter `ExecutionScope::with_plugin_telemetry`), so no factory guesses
a global identity. Steps of a transactional continuous model are not graph nodes, so
their telemetry is attributed to the owning transaction. A library without the
extension keeps the Host's own observations, and the missing internal telemetry
is reported; required metrics fail before construction, and a malformed
advertised extension is rejected.

`PluginSpanCollector` collects internal spans with bounded, nonblocking
submission and an owned worker (`TelemetryOptions::with_plugin_span_collector`).
With `otel-context`, wrap the host's span processor in
`OpenTelemetrySpanProcessor` and share it between the host's tracer provider and
the collector, so IDs, parentage and timestamps are kept rather than
recreated.

### Shut telemetry down in order

1. Stop the producers: shut down every `DrasiLib` instance and any other input.
2. Await `PluginSpanCollector::shutdown(timeout)`.
3. Await `ComponentLogRuntime::shutdown(timeout)`.
4. Shut down the tracer and meter providers.

Shutting down an instance does not shut down a collector or a logging runtime
that another instance shares. A cancelled shutdown wait does not discard the
owned worker; a retry joins it. Recorders and sampling callbacks must perform no
network I/O or recursive telemetry updates.

The [observability foundation tests](../tests/observability/observability_foundations.rs),
[graph observability tests](../tests/observability/graph_observability.rs),
[execution context tests](../tests/observability/execution_context.rs) and
[plugin telemetry tests](../tests/observability/plugin_telemetry.rs) cover these rules;
`make test-plugin-telemetry` runs the telemetry, context and logging checks
against rebuilt libraries.

## Inspection and diagnosing a running system

The controller publishes desired topology and observed state coherently.
[`engine/registry.rs`](../src/graph/engine/registry.rs) adds weak
in-process bindings used by ordinary facades and query read APIs. Weak
bindings keep inspection from extending storage or component lifetimes or
keeping a replaced generation alive. `ComponentHandle::wait_created` and
`wait_started` wait for this same registry publication, with generation fencing.
The internal observation channel can wake before public configuration and read
facets are published; it must not make these waits report readiness early on a
different executor thread.

[`inspection.rs`](../src/graph/inspection.rs) provides read-only
snapshots, coalesced observations and bounded history (the latest 256
publications). `DrasiLib::inspect_graph()` returns a `GraphInspector` over the
instance's graph and `inspect_inventory()` its inventory, every continuous
model's internals included; `DrasiLib::graph()` returns the serializable
`GraphSnapshot`. Every continuous model, a query included, is operated and
inspected through the general `*_continuous_model_*` API; there is no
query-only API. The compatibility translator in
[`runtime/events.rs`](../src/graph/runtime/events.rs) derives
Source/Query/Reaction lifecycle events synchronously from publication changes; it
does not keep a second lifecycle state machine.

Status publication shares the immutable desired snapshot, persistent ordered
observed maps and completed reports across that history. Registry maps are
persistent too. Component slots mark captured metadata dirty at construction and
reconfiguration boundaries, including failed captures, and only those entries are
refreshed during an observation-only publication. A topology publication rebuilds
its derived metadata once. Do not replace dirty capture with a revision-only
cache: a newly constructed query or schema reader can become available without
changing the topology.

The event translator caches only immutable component-kind lookups. It compares
shared observed maps for changed members, keeps current-member events ahead of
removals, and rechecks all members when desired metadata changes (including
record tokens). Health and completion updates select the producer's ordered
relationship range instead of scanning unrelated edges. Full topology exports
still cost work proportional to the exported graph.

To measure publication bookkeeping and live control and notification latency,
run
`cargo test --locked -p drasi-lib --lib -- --ignored publication_status_scaling publication_control_latency --nocapture --test-threads=1`.
The diagnostics cover 16, 1,024 and 4,096 components, and the live-control cases
run on both Tokio flavors. Ordinary regression tests separately enforce
structural sharing, one-member event selection, exact relationship ranges, weak
ownership and metadata refreshes that do not change the desired revision.

Query discovery uses the descriptor's Continuous Query flag and captured read capabilities, not a
hard-coded factory name. Inspect
[`runtime/graph_query.rs`](../src/graph/runtime/graph_query.rs) and
[`api.rs`](../src/graph/query/api.rs) when a query is
missing from the continuous-model APIs. Reading results never creates another
evaluator.

Source data discovery has its own asynchronous `SourceSchemaReader`, shared
through `drasi-contracts`. Capture its stable reader at component
construction without I/O, and populate the catalogue or worker view at
activation; returning a reader only after startup is too late for SDK capability
capture. The graph owns the reader and publishes weak, generation-fenced
references. `DrasiLib::get_source_schema_by_id` (and `_by_name`) and
`graph_schema` use it without locking a pending `next()` operation.

The optional `source_schema` extension bounds a complete MessagePack reply to
1 MiB and a read to 30 seconds, with one active read slot per activation. Stop or
removal wakes retired reads, and an old guard cannot clear a new activation's slot
or retarget its worker. "Unsupported or no schema" and "the read failed" are
different outcomes; never substitute a factory configuration schema or an empty
success for a catalogue error. See the
[SDK read lifecycle](../../components/plugin-sdk/src/export/source_schema.rs),
[Host reader](../../components/host-sdk/src/plugins/services/source_schema.rs) and
[Core inspection](../src/graph/runtime/inspection.rs).

Generic output reads use the same weak registry ownership and per-read
generation fencing; see [reading state](#reading-state-without-running-another-query)
before choosing snapshot, catch-up or live follow. The catalogue validates schema,
stream, epoch and logical progress on pending tail reads as well as at initial
resolution. [Read services](#output-read-services) have their own
ABI limits; do not diagnose a bounded-read rejection as missing query rows.

Public errors keep internal causes through [`error.rs`](../src/error.rs) instead
of reducing them to formatted strings. Use the public classification for broad
error categories and the typed cause for specific failures. Cleanup can fail in
several owners: inspect the retained aggregate (`OperationFailures`) or the
lifecycle report, not only its primary source chain, or a second resource that
still needs cleanup can disappear from the diagnosis.

An instance inventory comes from one coherent root publication. Separate
`DrasiLib` instances or child processes still do not form one global
transactional snapshot. A resource link shows a binding or ownership
relationship, not proof that every event used that resource. Private plugin
resources are visible only when reported. Topology-as-data excludes configuration
values, secrets and failure text; privileged configuration exports have different
exposure rules.

Use the failure phase, the generation and the relevant progress boundary
together:

| Symptom | First useful investigation |
|---|---|
| Node exists but never starts | Creation failure, a missing binding or resource, or unmet readiness in the controller; not just the instance's running flag |
| A persistent query refuses to start | Whether every source can replay from the saved progress, whether the provider supports atomic query output (`supports_atomic_query_output`), and the recovery policy |
| Subscriber is `Blocked` with a binding failure | An incompatible edge or dependency: compare the two [descriptions](#component-descriptions-and-connection-checks) named in the error |
| Reaction is `Running` but `Degraded` | A delivery being [retried in place](#reaction-delivery-failures); the failure holds the last error. Check `skipped_inputs` for a reaction that skips permanent failures. |
| A reaction connected to a query receives nothing | The edge's binding state and the output generation, then the reaction's input progress; results leave the graph only through reactions |
| A replayed event is skipped or applied twice | Immediate producer and query identity, logical versus transport sequence, receipt retention and handoff confirmation |
| A configuration request is refused | The `DefinitionError` issues: each names its location in the definition and what to change; a compatibility refusal names the requirement and its provider ([When the graph compares them](#when-the-graph-compares-them)) |
| A component is not created at start, the rest run | Check point 2: the log names the component and the requirement this process cannot meet |
| Chained persistent query fails with a gap or an epoch change after a restart | The upstream's retained history and the downstream's committed input position ([chained persistent queries](#chained-persistent-queries)); `AutoReset` repairs, Strict fails |
| A subscriber fails with a clock regression | The producer's incarnation went below the one recorded from it: the producer's clock went back ([Incarnations](#incarnations-order-an-outputs-numberings)) |
| A store keeps data of a deleted component | `DrasiLib::pruning_status`: the owner may be held by an undelivered journal, be `Unreachable` or the store `Unlisted` ([pruning](#orphaned-data-is-pruned-at-start)) |
| Temporal result disappears after a restart | The committed future queue, bootstrap state and the due-work transaction; not only the timer notification |
| A slow subscriber causes apparent upstream inactivity | Pipe capacity, subscriber cursors and pending output; distinguish backpressure from a dead worker |
| CDC will not start or acknowledge further history | The source's [port view](#producer-port-views): each subscriber's state and saved position, `history_unheld` and the source cursor; then source cleanup |
| A persistent query's edge fails with `CatchUpUnavailable` | The query's bootstrap lane: it must reach the source's paired provider through the source's `bootstrap` input (see [Catch-up requests](#catch-up-requests)) |
| A mixed bootstrap will not restart | Each child's preparation outcome, same-query owner binding, namespaced state and retained cleanup; do not silently reset persistent state |
| A replacement cannot acquire storage or a port | The previous generation's cleanup or retirement owner and retained worker joins |
| A schema is missing or stale | Construction-time reader capture, the catalogue generation, and stop and replacement fencing on the read side; not configuration-schema metadata |
| A restart still uses an expired credential | The negotiated `identity` resource and per-start provider resolution, not a construction-only password reference |

Logs, traces and metrics complement these publications (see
[Observability](#observability)). Profiling intervals can include queueing, waits
and storage, so do not read every elapsed interval as evaluator CPU time. Bounded
history and watch channels are diagnostic tools, not a lossless audit ledger.

Query progress measurements use `QueryApi` and its `QuerySourceProgress` and
result publications. `continuous_model_progress_metrics` fences the component generation
and lifecycle operation and rejects an output-reset mismatch; it does not create a
metrics-owned query cache. Publish the result view before confirming its input
position, so a reported committed input never leads the corresponding result
view. This is the query's processing boundary, before the graph's outgoing
acceptances and final handled-input acknowledgement. Missing or unready owners are
absent, not zero-valued observations.

Drasi Server's progress-metrics exporter (`drasi.continuous_model.progress.sequence`) reads
this same API away from query execution. These measurements show processing
progress, not completed external effects or a finished future queue. Recovery
checks still need receiver records and a known final input boundary; a retained
collector sample is not fresh proof. Do not subtract independent queries' output
counters or expose their maximum as a universal "graph caught up" result. Query
input, query output, replay transport and subscriber handled progress each need
their own scope and evidence.

Durable admission journals keep accepted input until every required
subscriber's cursor has passed it. Register each subscriber's resume position
before reading history, and keep pruning ownership through the storage
operation; cancelling a stop waiter must not abandon a prune. A journal head
describes committed storage, not an allocated but uncommitted sequence. A
positive head with no requested history is a gap, never a successful empty
replay.

## Reference: types, states and limits

This section collects the exact names, state machines and limits that the
explanations above refer to. The graph APIs are under `drasi_lib::graph` and
need no feature opt-in; rustdoc has the signatures.

### Main types

| Type | Responsibility |
|---|---|
| `Graph` | Owns component instances, connections, resources and the controller |
| `GraphRun` | The future that drives a standalone graph; its caller keeps polling it and awaits cleanup |
| `GraphControl` | Sends commands to the controller; it never mutates component objects directly |
| `GraphSnapshot` | Component and resource declarations, connection policies and reported inventory |
| `ObservedGraph` | Current creation, execution, health and failure observations |
| `GraphInspector` | Coherent snapshots and the latest 256 controller publications |
| `ResourceHandle` | A supplied resource object and, where it has one, its cleanup owner |
| `ComponentBatch` | Component declarations and supplied bindings added to an instance's graph |
| `GraphInventory` | The instance graph's coherent inventory, including queries, their helpers and shared providers |
| `QueryApi` | The optional read capability of a query: configuration, output and metrics |
| `InstanceGraph` (internal) | Owns the `DrasiLib` instance's graph task and its cleanup |
| `GraphQuery` (internal) | The generation-fenced API adapter for a query the instance graph owns; it has no evaluator or driver |

`DrasiLib::graph()` returns the serializable `GraphSnapshot`;
`component_graph()` returns the weak, read-only `ComponentGraphView`, which has
no mutation methods and stores no runtime instances. The graph's tasks run on the
host's Tokio runtime, current-thread or multi-thread; there is no worker-count
setting and no thread per component. Independent graph nodes can run on
different workers, while calls to one component stay serialized. The inner steps
of a `TransactionModel` are not independent execution units.

### Identities

| Identity | What it distinguishes |
|---|---|
| `ComponentId` | An immutable UUID; also the component's graph-node key |
| `ComponentName` | Editable, case-sensitive metadata, unique across all component kinds |
| `GraphRevision` | One version of the graph's declarations and reported inventory |
| `ComponentGeneration` | One constructed instance of a component |
| `OperationEpoch` | One operation on that instance |
| `GraphScope` | A registered graph plus the owner path to a nested graph |

A handle, command, observation or control message checks the identity it was
issued for, so a replacement never inherits an old handle. Internal lookups use
weak references; an expired reference is an error, never a reason to find
another object with the same name. Inventory across several instances also needs
each instance ID.

Names belong to `DesiredComponent` and `NodeSnapshot`, not to the immutable
`ComponentDescriptor` or the factory specification, and builders take the
`ComponentName` before the component. `GraphSnapshot::component_by_name` and
`GraphControl::component_handle_by_name` look names up; the returned handle is
bound to the UUID and generation. `GraphControl::rename_component`,
`ComponentHandle::rename` and `DesiredMutation::RenameComponent` change metadata
only: no plugin callback, replacement, new generation or rebinding.
`GraphError::DuplicateComponentId` and `DuplicateComponentName` carry the
existing component's safe metadata (UUID, name, role, implementation kind
and lifecycle), never its configuration or failure cause. Pending, failed and
stopped declarations keep their names until their removal completes.

### Execution roles and ports

| Execution role | Ports | Processing method |
|---|---|---|
| Source | One or more data outputs; optional bootstrap input and output | `Source::next` |
| Continuous model | One or more data inputs and outputs; optional bootstrap input and output | `ContinuousModel::transform` |
| Reaction | One or more data inputs; optional bootstrap input | `Reaction::handle`, or `handle_batch` when it batches |
| Service | None | `Service::run` |
| Bootstrap provider | One or more bootstrap outputs | Serves the sessions requested over the control plane |

A query is a continuous model with an optional `bootstrap` input and
`snapshot` output. Every role implements the six `Component` lifecycle hooks. A
descriptor names the component and its ports; each port has a direction, a kind
(`Data` or `Bootstrap`), a schema and connection requirements. Every data port
must eventually be connected; bootstrap ports may stay unconnected.

A data connection names `(component, port)` at both ends, its pipe and its
`RelationshipPolicy`. A strict graph build rejects cycles, duplicate identities,
unconnected mandatory ports, missing output streams and schema or capability
mismatches; incremental additions may wait for connections that must satisfy
the same rules. One producer output cannot feed two input ports of the same
subscriber, because separate queues would not keep that stream's order. An
absent producer or provider is an unresolved reference in `GraphSnapshot`, never
an invented component.

### States

Creation, execution and health are separate observations with their own enums.

**Graph controller, `GraphState`.**

```mermaid
stateDiagram-v2
    [*] --> Ready: graph built
    Ready --> Starting: start or run
    Completed --> Starting: start another run
    Starting --> Running: controller available
    Starting --> Stopping: failure or cancellation
    Running --> Stopping: completion, cancellation or fatal failure
    Stopping --> Completed: normal completion and cleanup
    Stopping --> Cancelled: cancellation and cleanup
    Stopping --> Failed: fatal failure and cleanup
    Stopping --> CleanupRequired: cleanup incomplete
    Starting --> CleanupRequired: run future dropped
    Running --> CleanupRequired: run future dropped
    CleanupRequired --> Cancelled: awaited cleanup succeeds
```

`Running` means the controller is active, not that every component runs.
`Graph::run` keeps a controller available without starting components;
`Graph::start` also requests activation. Only `Ready` and `Completed` accept a
new run.

**Component creation, `RealizationState`.**

| Value | Meaning |
|---|---|
| `Pending` | Declaration accepted; creation not finished |
| `Creating` | Validation and construction in progress |
| `Created` | The instance exists and its required creation and wiring conditions hold |
| `Blocked` | A required construction dependency or connection is unavailable |
| `CreationFailed` | Validation, construction or initialization failed |

```mermaid
stateDiagram-v2
    [*] --> Pending: add declaration
    Pending --> Creating: attempt creation
    Pending --> Created: accept supplied instance
    Pending --> Blocked: dependency unavailable
    Pending --> CreationFailed: validation fails
    Creating --> Created: success
    Creating --> Blocked: incomplete wiring
    Creating --> CreationFailed: failure or cancelled creation
    Blocked --> Created: required wiring completes
    Blocked --> Pending: prepare reconstruction
    CreationFailed --> Pending: permitted retry or replacement
    Created --> Pending: replace with a new instance
```

Only a retryable failure may be retried; a terminal one needs a changed
specification or removal.

**Component execution, `ComponentLifecycle`.**

```mermaid
stateDiagram-v2
    [*] --> Stopped
    Stopped --> Starting: requested start
    Starting --> Running: start hook or readiness confirmation
    Starting --> Failed: startup fails
    Running --> Quiescing: request pause
    Quiescing --> Quiesced: reach a processing boundary
    Quiesced --> Running: resume without start hook
    Starting --> Stopping: stop or cancellation
    Running --> Stopping: stop, replacement or removal
    Quiescing --> Stopping: stop supersedes pause
    Quiesced --> Stopping: stop requested
    Failed --> Stopping: cleanup
    Running --> Failed: processing fails
    Quiescing --> Failed: processing fails
    Stopping --> Stopped: stop hook succeeds
    Stopping --> Failed: stop fails
```

`Quiescing` is pausing and `Quiesced` paused. A component is normally ready
when its start hook succeeds; one that needs later confirmation declares it and
calls `ComponentControl::ready`. Source exhaustion sets `exhausted` and closes
the output without calling the stop hook. `started` records readiness of the
latest activation, not continuing health.

`ComponentHealth` is `Unknown`, `Healthy`, `Degraded` or `Unavailable`. A
failure keeps its `FailurePhase` (`Validation`, `Creation`, `Binding`,
`Activation`, `Processing`, `Stop`, `Removal` or `Control`), disposition,
original cause and time. A failed control handler degrades health without
stopping data processing.

**Component status, `ComponentStatus`.** The DrasiLib status reported in
events and per-component status calls (`Added`, `Starting`, `Running`,
`Stopping`, `Stopped`, `Removed`, `Reconfiguring`, `Error`) is derived from the
observations above ([`runtime/events.rs`](../src/graph/runtime/events.rs)):

| Observation | Status |
|---|---|
| A recorded failure, or `Failed` execution, except a processing failure retried in place while running or paused | `Error` |
| `Starting` / `Stopping` | `Starting` / `Stopping` |
| No lifecycle request yet, or creation unfinished | `Added` (`Stopped` for a replacement) |
| A creation failure acknowledged by an explicit stop | `Stopped` |
| Exhausted, or stopped after lifecycle activity | `Stopped` |
| `Quiescing` or `Quiesced` | `Reconfiguring` |
| Otherwise, including a delivery retried in place (health `Degraded`) | `Running` |

`Added` does not prove successful creation. A removed component is not kept as
a node: its lookup fails after removal.

**Resources and connections.** `ResourceRealization` is `Pending`, `Created`,
`CleanupRequired` or `Released`; `Created` means an object is bound, not that
its credentials or connection are healthy, and a resource's operational
failures usually surface on the component that uses it. `BindingState` is
`Declared`, `Binding`, `Bound`, `Draining` or `Failed`; unbinding can return a
retained connection to `Declared`. A connection's `DataAvailability` is
separate: `Unknown`, `Idle`, `Available`, `Unavailable` or `Exhausted`.

`GraphControl::start_requested` is revision-scoped and rejects overlapping
lifecycle or reconciliation work. To start a fixed set of created components
without racing an initial-binding reservation, use `GraphControl::start_members`
with each handle's generation: it queues behind conflicting work, reports each
member's outcome, and a replacement cannot inherit the request.

### Connections and delivery

| Pipe configuration | Guarantees and limits |
|---|---|
| `BoundedPipeConfig` | FIFO per stream, with backpressure |
| `BroadcastPipeConfig` | Bounded history with an explicit lag policy; no backpressure |
| `RetainedPipeConfig` with `MemoryEnvelopeStore` | Retained history inside the process |
| `RetainedPipeConfig` with `IndexedEnvelopeStore` | Durable acceptance and replay through a complete persistent index bundle |
| `RankedInputPipeConfig` | Keeps each producer's admitted order and selects among available heads by event time, input rank and sequence |
| `QosPipeConfig` | A subscriber endpoint of a shared `QosChannel` journal (see the [QoS guide](../../docs/reference/pipe-qos.md)) |

`EnvelopeCodec` validates records against registered schemas on decode and
keeps event metadata and annotations. Acceptance means the enqueue succeeded:
`ReactionCompletion::Handled` promises a later boundary than `Accepted`, and
the graph refuses acknowledgement-required delivery to an acceptance-only
reaction. `send_batch` reports the accepted entries and the failed or
unattempted remainder; a `SendFailure` whose `acceptance()` is `Unknown` may
have been written, so it is not proof that a retry is safe. Fan-out is not
atomic: a later branch can fail after earlier branches accepted, and a slow
branch backpressures its producer.

### Control messages

`ComponentControl` reaches only the current connected upstream and downstream
neighbours: data connections, host subscriptions and explicit control-only links
make them neighbours, and rewiring invalidates old senders and queued messages.
Control mailboxes are separate from data queues and are not durable. Each
component's mailbox holds 64 messages; a payload is at most 16 KiB
(`MAX_CONTROL_PAYLOAD_BYTES`) with JSON depth at most 64
(`MAX_CONTROL_JSON_DEPTH`). Sending does not wait for capacity, and a fan-out
reserves capacity for every recipient or fails. Graph-generated readiness and
availability notices use coalescing slots instead, keeping the latest state per
peer, direction and category even when the command queue is full.

A `ControlHandler` runs separately from mutable data calls, but blocking an
executor thread still delays other work. `require_downstream_ready` gates a
producer's startup on its subscribers; it is separate from a connection policy
that requires a running upstream, and opposing requirements deadlock.

### Changing a running graph

`GraphControl::preview(revision, mutations)` plans a change and
`reconcile(preview, bindings)` applies it after rechecking the revision and the
affected instances; a changed impact returns `GraphError::StalePreview`.
Supported mutations are add, replace, update, remove, connect, disconnect,
resource replacement, subscription changes, restart and retry. Conflicting
mutations are rejected rather than queued.

| `RemovalPolicy` | Behavior |
|---|---|
| `Reject` | Refuse a change that breaks a required dependency |
| `Cascade` | Include the dependent components |
| `Orphan` | Keep an explicitly allowed unresolved relationship |
| `Drain` | Wait for a supported completed-handling boundary |

A reaction-only replacement can keep its unconsumed input queue without
restarting upstream components. A pipe proves it is idle through
`PipeControl::is_idle`; queue metrics are not that proof. The desired-topology
commit preflights counters, slot leases and peer attachments before mutation and
publishes one coherent desired and observed revision, so a failure before that
point cannot partly replace the topology (stop and cleanup already done stay
done). After it, errors are carried in a `ReconciliationReport` whose
`committed` flag stays true; `ensure_committed` returns the whole rejected
report as a typed error and does not claim that accepted components are ready.

`GraphControl::force_cancel_components(revision, selection)` is explicit,
scoped escalation, not a graceful stop. The selection must cover the complete
resource domain, including aliases, dependent users and propagation boundaries;
an unprovable selection is refused before any effect.
`ForceCancellationReport.interrupted` keeps the damaged generations apart from
`cleanup`, and the same generation cannot restart. `GraphControl::cancel`, or
dropping a run, forces cancellation and can require storage reconstruction.

A rejected addition returns its supplied objects through
`GraphError::AdditionRejected`; take them back with `take()`, or let graph
disposal clean up the owned resources it transferred. Do not reduce that error
to a string. `Graph::shutdown` finishes component cleanup and `Graph::dispose`
also releases owned resource bindings; failed or cancelled cleanup keeps its
owner for a retry.

### Lifecycle budgets

Each budget is one absolute deadline covering lock admission and every later
phase; it is not restarted at each await. It bounds cooperative asynchronous
work only, not non-yielding code or a native fault.

| Budget | `GraphBuilder` | `DrasiLibBuilder` | `DrasiLibConfig` key | Default |
|---|---|---|---|---|
| Whole startup, including managed reconciliation | `startup_timeout` | `with_startup_timeout_ms` | `startupTimeoutMs` | 600000 ms |
| Whole stop or shutdown | `shutdown_timeout` | `with_shutdown_timeout_ms` | `shutdownTimeoutMs` | 60000 ms |
| Configuration resolution, construction and initialization, or an accepted update | `construction_timeout` | `with_construction_timeout_ms` | `constructionTimeoutMs` | 5000 ms |
| One resource's construction | `resource_construction_timeout` | `with_resource_construction_timeout_ms` | `resourceConstructionTimeoutMs` | 30000 ms |
| One component's input binding, start and output binding | `activation_timeout` | `with_activation_timeout_ms` | `activationTimeoutMs` | 300000 ms |
| One owner's cleanup | `cleanup_timeout` | `with_cleanup_timeout_ms` | `cleanupTimeoutMs` | 5000 ms |

Graph builders take a `Duration`; DrasiLib takes positive milliseconds, and
zero fails `build`. An expired budget returns a typed
`GraphError::LifecycleTimeout` (`LifecycleTimeoutError`) naming the owner,
operation, expired phase, budget and whether the request was accepted. Acceptance
is not completion: an accepted start can finish after its caller times out, and
a timed-out or cancelled stop blocks restart until cleanup is retried. A
permanent shutdown stays permanent even if its first cleanup times out.
`wait_created` and `wait_started` are observations bounded by their caller.

`DrasiLib::start` runs through an instance-owned coordinator, so its caller
waits for a result instead of holding the only future that can release the
startup gate. `stop` and `shutdown` advance the stop epoch, interrupt that wait
and join the coordinator before cleanup; a superseded start returns
`PartialStartError` with `StartupSupersededError` and cannot later mark the
instance running. Managed realization releases the instance gate before
construction and activation waits and keeps its pending graph request, so a stop
can interrupt the wait without losing the accepted definition. Configuration
acceptance and resource retirement stay serialized.

### Configuration snapshots

`DrasiLib::snapshot_configuration()` returns a summary per kind.
`snapshot_graph_configuration()` returns the complete versioned configuration:
the instance settings and every component's declaration and resource recipe in
the graph. Each component has its submitted values before construction, the
values captured from it at construction and reconfiguration, or an explicit
reason they are unavailable; a factory definition stays present when creation
fails. Collection retries when the graph changes underneath it and reports an
explicit error when it keeps changing. `DesiredTopology::resource_configurations`
keeps each resource's typed `ResourceEntry` recipe, which a host's
`ManagementResourceResolver` resolves. These exports can contain secret-bearing
configuration and must be protected like configuration files; they contain no
query rows, queued events or checkpoints.

### Inspection entities

| `GraphEntityKind` | Meaning |
|---|---|
| `Component` | Declaration, displayed kind, execution role and observations |
| `Resource` | A declared or supplied provider object and its cleanup state |
| `Plugin` | One exact plugin ID and version and the components that reference it |
| `PluginFamily` | One plugin ID with its represented versions and component references |
| `Pipe` | Port endpoints, provider description, policy, capabilities and binding observation; represented as a graph provider or a host subscription |

Links (`GraphEntityLinkKind`) are `UsesResource`, `DependsOnPlugin`,
`VersionOfPlugin`, `DependsOnData`, `ControlConnection`, `PipeInput`,
`PipeOutput`, `SubscriptionInput` and `SubscriptionOutput`. A
`ControlConnection` is notification adjacency, not a data dependency, and none of
these links replaces a `RelationshipPolicy`. `TopologySource` exposes them as
queryable graph nodes and relationships; it converges on the latest state rather
than replaying every intermediate publication. Supplied providers appear even
when unused; `ResourceHandle::with_shared_identity` deduplicates a shared
instance, and index aliases of one instance bind under the lexically first
name. Graph-as-data output omits configuration values, resolved secrets and
failure messages.

## Making and validating a change

### Keep the change in its owning layer

A queue-ordering fix belongs in the queue and scheduling path, a matching fix in
the shared evaluator, a snapshot-to-live handover fix in bootstrap and recovery,
and a replacement race in the controller and the cleanup owner involved. Follow
the data once across adapters before deciding that the engine lost it.

When extending a component, first decide which state it owns, what successful
processing proves, and whether a cancelled call can leave an obligation. Then
decide how that state is reconstructed and what the component declares about it.
A new method or capability flag is not the design by itself.

The essential review questions are:

- Can a component, binding or callback from an old generation act on the new one?
- If cancellation happens at each await, who still owns cleanup and pending work?
- Does every acknowledgement follow the boundary it claims?
- Do retries keep logical identity and reject conflicting or expired content?
- Are configuration intent, processing state and external effects kept distinct?
- Does the component's declaration claim exactly what it guarantees, and does a
  factory's `declare` equal the instance it builds?
- Does each lifecycle hook settle its own work, return `unsupported` rather than a
  silent success, and keep `dispose` with `Erase` idempotent?
- Does a reaction classify permanent failures, so that the graph does not retry them
  forever?
- Does the ordinary memory-only path take on work or allocations for an unused
  feature?
- Does a producer compare positions only through its position policy, without
  assuming unrelated counters are comparable?
- Can reset or bootstrap retirement race source-owned I/O after graph
  polling is paused?

### Measure the path actually changed

The fast path should not allocate durable receipt ledgers, shared journal
reservations or management machinery unless they are selected. Large opt-in
async branches can enlarge every future even when disabled; boxing just those
branches avoids charging all ordinary processing for them.

Use [`fast_path.rs`](../benches/fast_path.rs) for ordinary in-process work,
[`core_workload.rs`](../benches/core_workload.rs) for projection, aggregation
and join workloads, and the
[Host benchmark](../../components/host-sdk/examples/plugin_fast_path.rs)
for the dynamic-plugin boundary. The
[interleaved measurement driver](../benches/measure-fast-path.py) helps separate
real regressions from run-to-run noise. Compare the same dependency features,
storage, queue bounds, payloads and runtime flavor; a debug test duration is not
a production throughput claim.

The CPU-scaling reference uses eight queries, the evaluator's 256-step
reduction, a window of 32 and identical inputs on one, two and four workers. Its
acceptance thresholds are a median throughput of at least 1.25 times the
one-worker result with two workers and 1.5 times with four, with at least three
repetitions and exact result checks in every process. These are local reference
targets, not production service levels.

From the Core repository root, build the release bench binary and pass the
executable path Cargo prints to the driver:

```sh
cargo bench --locked -p drasi-lib --bench core_workload --no-run
python3 lib/benches/measure-core-workloads.py \
  CORE_WORKLOAD_EXECUTABLE target/cpu-scaling.json \
  --events 5000 --repetitions 3 --queries 8 --windows 32 --payload-bytes 0 \
  --executions application --runtimes multi-thread current-thread --workers 1 2 4 \
  --workloads cpu-heavy
```

Run without competing CPU-heavy builds. Record binary, plugin and provider
provenance and CPU time as well as elapsed time; worker names alone do not prove
parallel execution. Keep light, I/O-heavy and persistent workloads separate, and
account for the whole process tree when measuring isolated hosting.

### Test the boundary, then the adjacent paths

Run focused tests for the subsystem first. Scheduling and lifecycle changes need
current-thread and multithreaded coverage. Recovery changes need reopening with
real storage and failures before mutation, after mutation, before commit, after
commit and during cleanup. Cancellation after a commit but before its
acknowledgement is a different case from rollback before the commit.

Integration tests are a few area programs (`tests/<area>/main.rs`, one module
per topic), so select a topic by its module path. For example, from the
repository root:

```bash
# Routing, independent execution, lifecycle and control ownership.
cargo test --locked -p drasi-lib --test graph -- graph_dataflow::
cargo test --locked -p drasi-lib --test lifecycle -- runtime_lifecycle:: task_execution::
cargo test --locked -p drasi-lib --test reconciliation -- controller::

# Descriptions, reaction delivery failures, worker failures and bootstrap.
cargo test --locked -p drasi-lib --test graph -- component_description::
cargo test --locked -p drasi-lib --test pipes -- reaction_delivery_failures::
cargo test --locked -p drasi-lib --test lifecycle -- worker_failures::
cargo test --locked -p drasi-lib --test recovery -- graph_bootstrap::

# Shared owners, normal and batched handling, and composed initialization.
cargo test --locked -p drasi-lib --test recovery -- input_progress::
cargo test --locked -p drasi-lib --test queries -- queries::
cargo test --locked -p drasi-lib --lib graph::bootstrap::composite::tests

# Query recovery, and merger child-crash reconstruction.
cargo test --locked -p drasi-lib --test queries -- query_recovery::
cargo test --locked -p drasi-lib --test transactions -- time_merge::
```

These commands are examples of targeted selection, not the complete CI gate.
Empty graphs and valid declarations waiting for connections are supported; keep
their positive construction checks separate from invalid-topology preflight
checks. Duplicate ports, incompatible connections, cycles and invalid cleanup
limits must still be rejected before pipes are created or components start. Tests
involving source or reaction crates that depend on `drasi-lib` belong in
[`lib-integration-tests`](../../lib-integration-tests), to avoid dependency
cycles. Backend injection can be tested from `lib` with its backend test
features.

For progress and position interfaces, include the
[Host input-progress and position-policy suite](../../components/host-sdk/src/plugins/tests/input_progress.rs)
with freshly built independent libraries. For composed bootstrap, include the
[PostgreSQL/HTTP test](../../components/host-sdk/tests/postgres_http_bootstrap.rs)
on both Tokio flavors. It runs against a fresh Podman database and exercises
static and dynamic providers, a held HTTP snapshot with concurrent PostgreSQL
writes and a feedback fence, live input, restart and retirement hold and resume.
Follow its database and plugin prerequisites; a Rust-only mock is not equivalent
evidence. For a new or changed plugin, run the
[conformance kit](#test-plugins-with-the-conformance-kit) against both the
linked factory and the built library.

Use the connector-specific suites for source recovery behavior: PostgreSQL
[row, snapshot and transaction cases](../../components/sources/postgres/tests/live_transactions)
and MySQL [live replication](../../components/sources/mysql/tests/live_replication).
Check unequal snapshot positions and unrelated counters, the retention floor,
exact transaction effects, failure and cancellation, and explicit replacement.
Passing row output does not qualify whole-transaction output.

Use the [MySQL Host cases](../../components/host-sdk/tests/mysql_components/main.rs),
[SQLite Host cases](../../components/host-sdk/tests/sqlite_components/main.rs),
the [identity tests](../../components/host-sdk/src/plugins/services/identity/tests.rs)
and the [coordination cases](../../components/host-sdk/src/plugins/bootstrap/coordination/tests.rs).
Rebuild the libraries before dynamic runs and record their hashes. Cover both
Tokio flavors and real Server result and effect routes, secret rotation, partial
history, stale handles and failed or cancelled cleanup. Keep SQL Server's enabled
but unrun database scenarios explicitly unqualified under its deferral; unit,
metadata and compile-only checks do not replace them.

Test infrastructure is owned work too. Record exactly which containers, mounts
and anonymous volumes a test owns before removing anything; final disposal after a
normal run or a failed start must remove and verify only those resources.
Intermediate restart fixtures keep their data until final cleanup. Never prune
unknown, shared or demo volumes to make a test pass. Disk exhaustion and database
readiness failures remain failed evidence until the complete gate passes again.

Before a cross-cutting change is considered qualified, run `make test` and the
affected feature and service commands from the
[testing guide](../../docs/contributing/contributing-code/contributing-code-tests).
The CI workflows cover the workspace, explicit feature configurations, separately
built plugins and discovered container tests. An ignored process-crash worker
does not count as coverage without its passing parent crash driver. Keep
assertions about ordering, exact output and retained obligations; "the graph did
not panic" is not a sufficient oracle.

The reaction and middleware process-exit scenarios run from the repository
root:

```bash
make build-test-plugins
cargo test --locked -p drasi-host-sdk --features test-support,registry,fetcher,watcher \
  --test network_loopback reaction_crash -- --test-threads=1
cargo test --locked -p lib-integration-tests --test middleware_durability
```

The middleware target exits the process before delivery, during partial
fan-out, and before and after delivery confirmation.

The query and merger parent drivers run a normal `DrasiLib` in a separate
process, check that its live RocksDB cannot be opened by another owner, kill it
with SIGKILL at selected persistence boundaries and verify the reopen. Query
cases cover reset and deprovisioning intent and partial wipes, strict refusal of
incomplete state, and explicit retry with exact rows, high-water marks and
generations. Merger cases cover admission, emission, journal handoff and
confirmation with exact buffered, output and receipt recovery. They are selected
cases, not every provider's wipe path or a production fault matrix.

For the mutual-TLS macOS and Linux-VM profile, use the
[prepared-peer instructions](../../components/instance-host/README.md#qualified-unix-platforms-and-prepared-network-peer).
Do not count an unprepared ignored network case as acceptance, or substitute an
injected loopback error for the required receipt fault.

Use the [remaining work](computation-graph-remaining-work.md) and the
[current limits](componentgraph-vs-computationgraph.md#current-limits)
when making release claims. Framework support, one backend test and
production-duration operational evidence are different levels of confidence.

<a id="current-qualification-is-evidence-for-named-scopes"></a>

### Qualification is evidence for named scopes

Qualification evidence applies to the exact scope that produced it: the source
revision, the rebuilt binaries and plugin libraries, the providers and storage,
the Tokio flavor and the platform. Record those with every result. A run against
an older revision, or a targeted result alone, is not evidence for new binaries.
Repeated profile executions are not unique-test counts, because many ignored
workers run through their parent drivers.

The remaining-work list keeps per-requirement evidence and unresolved
qualification rather than one overall readiness grade. SQL Server live
qualification is explicitly deferred. Assess remaining connector conversions,
external-effect gaps, persistent-input-pipe combinations, bounded-read
limits and other open work for the deployment being changed. Do not describe all
persistent replay as missing when specific reopen cases pass, or describe
every combination as complete because one profile passed.

For a cross-cutting data-contract change, rerun the supported profiles and the
matching-built demonstrations that the change affects. A documentation-only edit
does not require rerunning runtime builds.

<a id="what-changed-from-componentgraph"></a>
<a id="translate-the-old-code-map-before-following-a-bug"></a>

## Appendix: map from the ComponentGraph-based design

This appendix is for engineers who know the ComponentGraph-based `drasi-lib`. In
that design, Source, Query and Reaction managers coordinate their runtime paths
around a shared ComponentGraph that records component metadata, relationships,
runtime references and lifecycle history. That design also has registry-first
registration, continuous queries with persistent indexes and source checkpoints,
multiple subscribers and independently spawned query workers, so none of those are
specific to ComputationGraph. The difference is **who coordinates the work**. The
[capability comparison](componentgraph-vs-computationgraph.md) describes which
behavior is preserved, generalized or added.

| Concern | ComponentGraph-based design | ComputationGraph |
|---|---|---|
| Execution | Managers coordinate their runtime paths around the shared graph | A graph controller owns component operations and connection lifecycles; the `DrasiLib` APIs adapt to it |
| Composition | Runtime paths specialized for sources, continuous queries and reactions | Typed ports and pipes compose sources, continuous models, queries, reactions, services and bootstrap providers |
| Status | Managers and components send updates to an asynchronous graph-update task | The controller publishes execution state; component status and events are derived synchronously from that publication |
| Connection guarantees | Subscription and queue behavior inside the specialized paths | Connections declare schema, flow-control and completion requirements, and component descriptions are checked when edges bind |
| Replacement | Manager-specific lifecycle orchestration | Revision-, generation- and operation-checked changes coordinated with the affected components and resources |
| Recovery reasoning | Source-, query- and reaction-specific recovery contracts | Those contracts remain, and components can also expose processing, publication, replay and destination obligations |

One ownership model enables reusable processing without a query, transactional
continuous model sequences, durable multicast, explicit source-time merging and
capability-checked recovery paths. It also gives maintainers one model to extend
instead of a manager or executor per processing shape. It does not make every
path durable, turn all branches into one transaction or make an external effect
exactly-once.

Fan-out is a general graph capability in both designs. A source can feed several
continuous models or queries, and a continuous model can feed several continuous models and
reactions. One producer is reused, while each required subscriber keeps its own
progress owner and recovery boundary. This is separate from choosing a multicast
journal for the connecting pipes.

| Familiar place or responsibility | Owner in ComputationGraph and first files to inspect |
|---|---|
| Manager registration and object lookup | The configuration owner ([`management/`](../src/management.rs)) accepts definitions; [`graph/runtime.rs`](../src/graph/runtime.rs) assembles declarations; [`engine/registry.rs`](../src/graph/engine/registry.rs) publishes the authoritative objects and state; components are addressed by ID or by name |
| Query worker, subscription forwarders and future-queue reader | A graph definition's `drasi.continuous-model/query` entry, or [`pipeline.rs`](../src/graph/query/pipeline.rs) and the [Host query adapter](../../components/host-sdk/src/plugins/factory/query.rs) for `QueryConfig`, assemble resources and helpers; [`engine/processing.rs`](../src/graph/engine/processing.rs) runs nodes; the [query plugin](../../components/continuous-models/query/src/lib.rs) uses [shared execution](../../components/query-common/src/execution.rs) |
| Query-language evaluation | [`core/src/graph/query_adapter.rs`](../../core/src/graph/query_adapter.rs) calls the shared [`QueryEvaluator`](../../core/src/query/evaluator.rs) |
| Source and result channels | [`ranked.rs`](../src/graph/pipe/ranked.rs) merges a query's inputs; pipes own per-connection acceptance and handling; results leave the graph through reactions, and the [output catalogue](../src/graph/output/catalogue.rs) serves their starting state |
| Component start, stop and status updates | [`engine/controller.rs`](../src/graph/engine/controller.rs) owns operations and the lifecycle hooks; registry publication drives [`runtime/events.rs`](../src/graph/runtime/events.rs) synchronously |
| Query persistence and output cache | Host and Core resources own storage and transactions; shared [publication](../../components/query-common/src/publication.rs), [recovery](../../components/query-common/src/recovery.rs) and [output](../../components/query-common/src/query_output.rs) keep canonical state without a Host row mirror |

For example, fixing a missing source subscription still requires understanding
the source plugin. But adding a worker loop beside the graph would bypass the
graph's lifecycle, progress and cancellation rules rather than fix them.

The ComponentGraph-based design is pinned for reference: the
[ComponentGraph module](https://github.com/drasi-project/drasi-core/blob/261b8d40d35ce203a7f4aaae0028956d76a8def4/lib/src/component_graph/mod.rs),
the [manager-owned query path](https://github.com/drasi-project/drasi-core/blob/261b8d40d35ce203a7f4aaae0028956d76a8def4/lib/src/queries/manager.rs)
and the [status-update loop in `lib_core.rs`](https://github.com/drasi-project/drasi-core/blob/261b8d40d35ce203a7f4aaae0028956d76a8def4/lib/src/lib_core.rs).
In this checkout, [`component_graph/graph.rs`](../src/component_graph/graph.rs)
contains `ComponentGraphView`, which holds a weak runtime reference and provides
read-only views; it is not a second mutable runtime.
